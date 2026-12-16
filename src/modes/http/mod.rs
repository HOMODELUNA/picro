//! HTTP mode: an axum server that hosts the Web UI and a minimal JSON API.
//!
//! Ticket 01 covers the server and static-asset slice only. Chat, session, and
//! model endpoints belong to later tickets; `/api/*` currently returns a JSON
//! 404 so it can never fall back to the SPA HTML.

mod assets;
mod auth;
mod cli;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware;
use axum::response::Response;
use axum::routing::get;
use serde_json::json;

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::error::AppError;
use crate::exit;

pub use assets::WebAssets;
pub use cli::{
    DEFAULT_HOST, DEFAULT_PORT, HOST_ENV, HttpEnv, HttpSettings, PORT_ENV, WEBUI_ASSETS_ENV,
};

/// Shared server state.
#[derive(Clone)]
pub struct AppState {
    assets: Option<WebAssets>,
    bind_host: String,
}

/// Build the router with the default loopback host policy.
pub fn app(assets: Option<WebAssets>) -> Router {
    app_with_host(assets, DEFAULT_HOST)
}

/// Build the router for a specific bind host.
pub fn app_with_host(assets: Option<WebAssets>, bind_host: impl Into<String>) -> Router {
    let state = AppState {
        assets,
        bind_host: bind_host.into(),
    };

    Router::new()
        .route("/healthz", get(healthz))
        .fallback(static_handler)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::validate_host,
        ))
        .with_state(state)
}

/// Run HTTP mode until a termination signal arrives.
pub fn run_blocking(cli: &Cli, _diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    let settings = cli::resolve(cli)?;
    let cwd = crate::prompt::current_dir()?;
    let assets = WebAssets::discover(settings.assets.as_deref(), &cwd)?;

    if assets.is_none() {
        eprintln!(
            "picro: warning: Web UI assets were not found; starting API-only. Build them with `pnpm --dir web build` and pass `--webui-assets web/dist`."
        );
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(serve(settings, assets))?;
    Ok(exit::OK)
}

async fn serve(settings: HttpSettings, assets: Option<WebAssets>) -> Result<(), AppError> {
    let listener = tokio::net::TcpListener::bind((settings.host.as_str(), settings.port))
        .await
        .map_err(|err| {
            AppError::runtime(format!(
                "cannot bind {}:{}: {err}",
                settings.host, settings.port
            ))
        })?;
    let address = listener
        .local_addr()
        .map_err(|err| AppError::runtime(format!("cannot read the bound HTTP address: {err}")))?;

    eprintln!("picro: Web UI listening on http://{address}");

    axum::serve(listener, app_with_host(assets, settings.host.clone()))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|err| AppError::runtime(format!("HTTP server failed: {err}")))
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let Ok(mut terminate) = signal(SignalKind::terminate()) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };

        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn healthz(State(state): State<AppState>) -> Response {
    let body = json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "webui": state.assets.is_some(),
    })
    .to_string();

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(body))
        .unwrap_or_else(|_| {
            assets::plain_error(StatusCode::INTERNAL_SERVER_ERROR, "cannot build response")
        })
}

async fn static_handler(State(state): State<AppState>, request: Request) -> Response {
    let path = request.uri().path();

    if assets::is_api_path(path) {
        return api_not_found();
    }

    let method = request.method();
    if method != Method::GET && method != Method::HEAD {
        return assets::plain_error(StatusCode::NOT_FOUND, "not found");
    }

    match &state.assets {
        Some(web) => {
            web.serve(method, path, accept_html(request.headers()))
                .await
        }
        None => missing_assets(path),
    }
}

fn accept_html(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
}

fn api_not_found() -> Response {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(r#"{"error":"not found"}"#))
        .unwrap_or_else(|_| {
            assets::plain_error(StatusCode::INTERNAL_SERVER_ERROR, "cannot build response")
        })
}

fn missing_assets(path: &str) -> Response {
    if path == "/" || path == "/index.html" {
        assets::plain_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "picro Web UI assets are not available.\n\nBuild the Web UI and start picro with its directory:\n  pnpm --dir web build\n  picro --mode http --webui-assets web/dist",
        )
    } else {
        assets::plain_error(StatusCode::NOT_FOUND, "not found")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    async fn request(router: Router, method: Method, uri: &str, accept: Option<&str>) -> Response {
        let mut builder = HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:30141");
        if let Some(accept) = accept {
            builder = builder.header(header::ACCEPT, accept);
        }
        router
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn fixture() -> (tempfile::TempDir, WebAssets) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dist");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(
            root.join("index.html"),
            "<!doctype html><title>picro</title>",
        )
        .unwrap();
        std::fs::write(root.join("assets/app-abc123.js"), "console.log('picro');").unwrap();
        std::fs::write(
            root.join("sw.js"),
            "self.addEventListener('fetch', () => {});",
        )
        .unwrap();
        std::fs::write(root.join("manifest.webmanifest"), "{}").unwrap();
        let web = WebAssets::open(&root).unwrap();
        (dir, web)
    }

    async fn body_text(response: Response) -> String {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn healthz_reports_the_server_state() {
        let (_dir, web) = fixture();
        let response = request(app(Some(web)), Method::GET, "/healthz", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let value: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(value["status"], "ok");
        assert_eq!(value["webui"], true);
    }

    #[tokio::test]
    async fn serves_index_hashed_assets_and_revalidation_files_with_the_right_cache_policy() {
        let (_dir, web) = fixture();
        let router = app(Some(web));

        let response = request(router.clone(), Method::GET, "/", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            assets::NO_STORE
        );

        let response = request(router.clone(), Method::GET, "/assets/app-abc123.js", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            assets::IMMUTABLE
        );

        let response = request(router.clone(), Method::GET, "/sw.js", None).await;
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            assets::REVALIDATE
        );

        let response = request(router.clone(), Method::GET, "/manifest.webmanifest", None).await;
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            assets::REVALIDATE
        );
    }

    #[tokio::test]
    async fn spa_routes_fall_back_to_index_for_html_navigation() {
        let (_dir, web) = fixture();
        let response = request(
            app(Some(web)),
            Method::GET,
            "/sessions/abc",
            Some("text/html,application/xhtml+xml"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            assets::NO_STORE
        );
        assert!(body_text(response).await.contains("<title>picro</title>"));
    }

    #[tokio::test]
    async fn non_html_or_missing_assets_do_not_fall_back() {
        let (_dir, web) = fixture();
        let router = app(Some(web));

        let response = request(router.clone(), Method::GET, "/sessions/abc", None).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = request(
            router.clone(),
            Method::GET,
            "/assets/missing.js",
            Some("text/html"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn api_paths_return_json_and_never_the_spa_shell() {
        let (_dir, web) = fixture();
        let router = app(Some(web));

        for path in ["/api", "/api/sessions", "/api/agent/1/events"] {
            let response = request(router.clone(), Method::GET, path, Some("text/html")).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(
                response.headers().get(header::CONTENT_TYPE).unwrap(),
                "application/json"
            );
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL).unwrap(),
                "no-store"
            );
            assert!(!body_text(response).await.contains("<html"));
        }
    }

    #[tokio::test]
    async fn rejects_path_traversal_and_directory_listings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dist");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), "index").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "top secret").unwrap();
        let router = app(Some(WebAssets::open(&root).unwrap()));

        for path in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/%2e%2e%2fsecret.txt",
            "/assets/../../secret.txt",
        ] {
            let response = request(router.clone(), Method::GET, path, Some("text/html")).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(!body_text(response).await.contains("top secret"), "{path}");
        }

        let response = request(router, Method::GET, "/assets/", Some("text/html")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn missing_assets_start_in_api_only_mode_with_a_clear_root_message() {
        let router = app(None);

        let response = request(router.clone(), Method::GET, "/", None).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_text(response).await.contains("pnpm --dir web build"));

        let response = request(router.clone(), Method::GET, "/healthz", None).await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = request(router, Method::GET, "/api/sessions", None).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
    }

    #[tokio::test]
    async fn head_returns_headers_without_a_body() {
        let (_dir, web) = fixture();
        let response = request(app(Some(web)), Method::HEAD, "/", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            assets::NO_STORE
        );
        assert!(body_text(response).await.is_empty());
    }

    #[tokio::test]
    async fn rejects_foreign_host_headers_on_loopback_binds() {
        let (_dir, web) = fixture();
        let response = app(Some(web))
            .oneshot(
                HttpRequest::builder()
                    .uri("/healthz")
                    .header(header::HOST, "evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
