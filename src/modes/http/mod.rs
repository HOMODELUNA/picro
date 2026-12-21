//! HTTP mode: an axum server that hosts the Web UI, its static assets, and the
//! JSON API behind the page.
//!
//! Ticket 01 built the server and the static slice; ticket 03 adds the chat loop:
//! create a session, send a command, read its state, and stream its events. Every
//! other `/api/*` path answers `501` in the plan's `unsupported` shape, so the
//! page can tell a missing feature from a wrong request.

mod api;
mod assets;
mod auth;
mod capabilities;
mod catalog;
mod cli;
mod files;
mod git;
mod models;
mod preferences;
mod project;
mod session;
mod session_detail;
mod sse;
mod terminal;
mod terminal_api;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware;
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::json;

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::error::AppError;
use crate::exit;
use crate::provider::HttpProvider;

pub use assets::WebAssets;
pub use cli::{
    DEFAULT_HOST, DEFAULT_PORT, HOST_ENV, HttpEnv, HttpSettings, PORT_ENV, WEBUI_ASSETS_ENV,
};
pub use session::{Registry as SessionRegistry, SessionHandle};

/// Shared server state.
#[derive(Clone)]
pub struct AppState {
    pub(crate) assets: Option<WebAssets>,
    bind_host: String,
    /// Live session actors, one thread each.
    pub(crate) sessions: Arc<SessionRegistry>,
    /// The provider every session streams through.
    pub(crate) provider: Arc<dyn crate::provider::Provider>,
    /// The command line a new session is prepared from.
    pub(crate) cli: Arc<Cli>,
    /// The server's working directory, reported to the page and used as the
    /// default for a new session.
    pub(crate) cwd: PathBuf,
    /// The resolved agent directory, where sessions are discovered.
    pub(crate) agent_dir: PathBuf,
    /// How long an idle session actor keeps its file open.
    ///
    /// Held in the state rather than read from the environment at each use, so a
    /// server's behaviour is fixed at startup and a test can run two servers with
    /// different timeouts in one process.
    pub(crate) idle_timeout: std::time::Duration,
    /// The shells pages have open, and how long one may sit unwatched.
    pub(crate) terminals: Arc<terminal_api::Terminals>,
    /// How long a terminal with no page watching is kept.
    pub(crate) terminal_grace: std::time::Duration,
    /// What the last catalog scan read, so a poll over unchanged session
    /// files does not read them again.
    pub(crate) catalog: Arc<std::sync::Mutex<catalog::CatalogCache>>,
}

impl AppState {
    /// The catalog for the agent directory, reusing every file that has not
    /// changed since the last scan.
    ///
    /// Every route that needs the catalog goes through here: an id is resolved
    /// to a path through it, so a route that scanned on its own would be a
    /// second full read of every session file per request.
    pub(crate) fn catalog(&self) -> catalog::Catalog {
        let mut cache = self
            .catalog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        catalog::scan_cached(&self.agent_dir, self.cli.session_dir.as_deref(), &mut cache)
    }
}

/// Build the router with the default loopback host policy.
pub fn app(assets: Option<WebAssets>) -> Router {
    app_with_host(assets, DEFAULT_HOST)
}

/// Build the router for a specific bind host.
pub fn app_with_host(assets: Option<WebAssets>, bind_host: impl Into<String>) -> Router {
    router(state_for(assets, bind_host, Arc::new(UnavailableProvider)))
}

/// Build the router around a provider and a command line, which is what the
/// tests and [`run_blocking`] need.
pub fn app_with(
    assets: Option<WebAssets>,
    bind_host: impl Into<String>,
    cli: &Cli,
    provider: Arc<dyn crate::provider::Provider>,
    idle_timeout: std::time::Duration,
) -> Router {
    let mut state = state_for(assets, bind_host, provider);
    state.idle_timeout = idle_timeout;
    state.cli = Arc::new(cli.clone());
    // The catalog scans the agent directory the command line selects, not the
    // process default: a test or a `--agent-dir` run must never read the user's
    // real sessions.
    if let Ok(agent_dir) = crate::config::paths::resolve_agent_dir(cli.agent_dir.as_deref()) {
        state.agent_dir = agent_dir;
    }
    router(state)
}

fn state_for(
    assets: Option<WebAssets>,
    bind_host: impl Into<String>,
    provider: Arc<dyn crate::provider::Provider>,
) -> AppState {
    AppState {
        assets,
        bind_host: bind_host.into(),
        sessions: Arc::new(SessionRegistry::new()),
        provider,
        cli: Arc::new(default_cli()),
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        agent_dir: crate::config::paths::resolve_agent_dir(None)
            .unwrap_or_else(|_| PathBuf::from(".pi")),
        idle_timeout: session::IDLE_TIMEOUT,
        terminals: Arc::new(terminal_api::Terminals::new()),
        terminal_grace: terminal::RECONNECT_GRACE,
        catalog: Arc::new(std::sync::Mutex::new(catalog::CatalogCache::default())),
    }
}

/// A command line with no arguments, for routers built without [`run_blocking`].
///
/// The static-asset routes never read it; only a session actor does, and that
/// path always has the real one.
fn default_cli() -> Cli {
    Cli::try_parse_normalized_from(["picro"]).expect("the bare command line parses")
}

/// A provider that refuses every request, for routers no session actor uses.
struct UnavailableProvider;

impl crate::provider::Provider for UnavailableProvider {
    fn stream<'a>(
        &'a self,
        _request: &'a crate::provider::ChatRequest,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<crate::provider::EventStream, AppError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async {
            Err(AppError::unsupported(
                "this server was built without a provider",
            ))
        })
    }
}

/// Build the router around a prepared state.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/capabilities", get(api::capabilities))
        .route("/api/agent/running", get(api::running))
        .route("/api/agent/new", post(api::new_session))
        .route("/api/agent/{id}", get(api::state).post(api::command))
        .route("/api/agent/{id}/events", get(api::events))
        .route("/api/agent/{id}/lease", post(api::lease))
        .route(
            "/api/settings",
            get(api::read_settings).put(api::write_settings),
        )
        // Both forms: the root of the file tree, and any path below it.
        .route("/api/files", get(api::read_file_root))
        .route("/api/files/{*path}", get(api::read_file))
        .route("/api/file-index", get(api::file_index))
        .route("/api/git/status", get(git::status_route))
        .route("/api/git/diff", get(git::diff_route))
        .route("/api/worktrees", get(git::worktrees_route))
        .route("/api/cwd/validate", post(api::validate_cwd))
        .route(
            "/api/project-trust",
            get(api::project_trust).post(api::set_project_trust),
        )
        .route("/api/home", get(api::home_directory))
        .route("/api/default-cwd", get(api::default_cwd))
        .route("/api/models", get(api::list_models))
        .route("/api/models/default", get(api::default_model))
        .route("/api/models/enabled", get(api::enabled_models))
        .route("/api/tools/settings", get(api::tool_settings))
        .route("/api/sessions", get(api::sessions))
        .route(
            "/api/sessions/{id}",
            get(api::session_detail).delete(api::delete_session),
        )
        .route("/api/sessions/{id}/context", get(api::session_context))
        .route("/api/terminal", post(terminal_api::create))
        .route(
            "/api/terminal/{id}",
            get(terminal_api::detail)
                .post(terminal_api::command)
                .delete(terminal_api::delete),
        )
        .route("/api/terminal/{id}/events", get(terminal_api::events))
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

    let provider = HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(serve(settings, assets, cli, provider))?;
    Ok(exit::OK)
}

async fn serve(
    settings: HttpSettings,
    assets: Option<WebAssets>,
    cli: &Cli,
    provider: HttpProvider,
) -> Result<(), AppError> {
    let cwd = crate::prompt::current_dir()?;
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

    let terminal_grace = std::env::var("PICRO_WEB_TERMINAL_GRACE_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
        .unwrap_or(terminal::RECONNECT_GRACE);
    let state = AppState {
        assets,
        bind_host: settings.host.clone(),
        sessions: Arc::new(SessionRegistry::new()),
        provider: Arc::new(provider),
        cli: Arc::new(cli.clone()),
        cwd,
        agent_dir: crate::config::paths::resolve_agent_dir(cli.agent_dir.as_deref())?,
        idle_timeout: session::idle_timeout(),
        terminals: Arc::new(terminal_api::Terminals::new()),
        terminal_grace,
        catalog: Arc::new(std::sync::Mutex::new(catalog::CatalogCache::default())),
    };
    let sessions = state.sessions.clone();
    let terminals = state.terminals.clone();
    let reaper = spawn_terminal_reaper(terminals.clone(), state.terminal_grace);

    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|err| AppError::runtime(format!("HTTP server failed: {err}")))?;
    reaper.abort();
    sessions.close_all();
    terminals.close_all();
    Ok(())
}

/// Close the terminals no page has watched for `grace`.
///
/// A shell outlives a page reload by `grace`, so a reconnect keeps its screen; a
/// tab that is gone for good leaves no shell behind. A shell running a program in
/// the foreground is kept, because closing it would kill the work rather than the
/// reader.
fn spawn_terminal_reaper(
    terminals: Arc<terminal_api::Terminals>,
    grace: std::time::Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // A short pass keeps a `PICRO_WEB_TERMINAL_GRACE_MS` test prompt, and a
        // long grace in production costs a card of work per tick.
        let tick = (grace / 4).max(std::time::Duration::from_millis(50));
        let mut timer = tokio::time::interval(tick);
        loop {
            timer.tick().await;
            terminals.registry().reap(grace);
        }
    })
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
    // `cwd` is what the page opens new sessions in: a browser cannot know where
    // picro was started, and the API needs a real directory.
    let body = json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "webui": state.assets.is_some(),
        "cwd": state.cwd.to_string_lossy(),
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
        return api_not_found(path);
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

/// Answer an `/api/*` path no route matched.
///
/// Two different things can land here, and the plan's single `501` for both would
/// mislead: a path belonging to a feature this build lacks (the file explorer, the
/// terminal) is a capability boundary the page should explain, while a path that
/// belongs to nothing is a typo the client should fix. The capability table
/// decides which is which.
fn api_not_found(path: &str) -> Response {
    let api_path = path.trim_start_matches("/api").trim_start_matches('/');
    match capabilities::missing_for(api_path) {
        Some(capability) => api::unsupported_named(capability.name, capability.plural),
        None => api::unknown_path(api_path),
    }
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
        assert!(value["cwd"].as_str().is_some_and(|cwd| !cwd.is_empty()));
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

        // A path belonging to a feature this build lacks says so.
        for path in ["/api/mcp/status", "/api/plugins"] {
            let response = request(router.clone(), Method::GET, path, Some("text/html")).await;
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED, "{path}");
            assert_eq!(
                response.headers().get(header::CONTENT_TYPE).unwrap(),
                "application/json"
            );
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL).unwrap(),
                "no-store"
            );
            let body = body_text(response).await;
            assert!(body.contains("\"code\":\"unsupported\""), "{body}");
            assert!(!body.contains("<html"));
        }

        // A path belonging to nothing is the client's mistake, not a missing
        // feature, so a page does not hide an entry for a typo.
        for path in ["/api", "/api/typo"] {
            let response = request(router.clone(), Method::GET, path, Some("text/html")).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            let body = body_text(response).await;
            assert!(body.contains("\"code\":\"unknown_route\""), "{body}");
            assert!(!body.contains("<html"));
        }
    }

    #[tokio::test]
    async fn an_unknown_agent_id_reports_no_running_session() {
        let (_dir, web) = fixture();
        let router = app(Some(web));

        // pi-web polls this endpoint for a session it may not have started yet,
        // so an absent session is an answer, not an error.
        let response = request(
            router.clone(),
            Method::GET,
            "/api/agent/does-not-exist",
            Some("text/html"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(value, serde_json::json!({ "running": false }));

        // Opening a stream for a session that does not exist is an error.
        let response = request(
            router,
            Method::GET,
            "/api/agent/does-not-exist/events",
            Some("text/html"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert!(!body_text(response).await.contains("<html"));
    }

    #[tokio::test]
    async fn running_reports_no_sessions_before_any_open() {
        let (_dir, web) = fixture();
        let response = request(app(Some(web)), Method::GET, "/api/agent/running", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(value["runningSessionIds"], serde_json::json!([]));
        assert!(value["serverNow"].is_number());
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

        // The API keeps working without any Web UI assets.
        let response = request(router.clone(), Method::GET, "/api/agent/running", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );

        // The session catalog works with no assets and no session file.
        let response = request(router.clone(), Method::GET, "/api/sessions", None).await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = request(router, Method::GET, "/api/mcp/status", None).await;
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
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
