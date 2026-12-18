use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use picro::modes::http::{WebAssets, app};
use tower::ServiceExt;

const NO_STORE: &str = "no-cache, no-store, must-revalidate";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

fn fixture() -> (tempfile::TempDir, WebAssets) {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("dist");
    std::fs::create_dir_all(root.join("assets")).expect("create assets");
    std::fs::write(
        root.join("index.html"),
        "<!doctype html><title>picro</title>",
    )
    .expect("write index.html");
    std::fs::write(root.join("assets/app-abc123.js"), "console.log('picro');")
        .expect("write asset");
    std::fs::write(dir.path().join("secret.txt"), "top secret").expect("write secret");
    let web = WebAssets::open(&root).expect("open assets");
    (dir, web)
}

async fn request(router: Router, uri: &str, accept: Option<&str>) -> axum::response::Response {
    let mut builder = Request::builder()
        .uri(uri)
        .header(header::HOST, "127.0.0.1:30141");
    if let Some(accept) = accept {
        builder = builder.header(header::ACCEPT, accept);
    }
    router
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("response")
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    String::from_utf8(bytes.to_vec()).expect("utf-8 body")
}

#[tokio::test]
async fn serves_the_index_and_hashed_assets_with_the_expected_cache_headers() {
    let (_dir, web) = fixture();
    let router = app(Some(web));

    let response = request(router.clone(), "/", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        NO_STORE
    );

    let response = request(router, "/assets/app-abc123.js", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        IMMUTABLE
    );
}

#[tokio::test]
async fn spa_routes_fall_back_only_for_html_navigation() {
    let (_dir, web) = fixture();
    let router = app(Some(web));

    let response = request(router.clone(), "/sessions/abc", Some("text/html")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_text(response).await.contains("<title>picro</title>"));

    let response = request(router, "/sessions/abc", Some("application/json")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn api_paths_never_receive_html() {
    let (_dir, web) = fixture();
    // A path the API does not serve yet answers in the plan's `unsupported`
    // shape, never with the SPA shell.
    let response = request(app(Some(web)), "/api/mcp/status", Some("text/html")).await;
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    assert!(!body_text(response).await.contains("<html"));
}

#[tokio::test]
async fn traversal_and_directory_requests_are_rejected() {
    let (_dir, web) = fixture();
    let router = app(Some(web));

    for path in ["/%2e%2e/secret.txt", "/assets/../../secret.txt"] {
        let response = request(router.clone(), path, Some("text/html")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!body_text(response).await.contains("top secret"), "{path}");
    }

    let response = request(router, "/assets/", Some("text/html")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn no_assets_starts_api_only_and_explains_the_root_request() {
    let response = request(app(None), "/", None).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(body_text(response).await.contains("pnpm --dir web build"));
}
