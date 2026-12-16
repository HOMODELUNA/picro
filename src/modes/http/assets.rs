//! Web UI asset discovery, path validation, and static responses.

use std::fs;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Method, StatusCode, header};
use axum::response::Response;
use percent_encoding::percent_decode_str;

use crate::error::AppError;

/// The file a Web UI build must contain.
pub const INDEX_FILE: &str = "index.html";

/// HTML entry points are never cached: a new build must take effect at once.
pub const NO_STORE: &str = "no-cache, no-store, must-revalidate";
/// Vite emits content-hashed files under `assets/`.
pub const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// Service workers and manifests must be revalidated on every load.
pub const REVALIDATE: &str = "public, max-age=0, must-revalidate";
/// Other static files may be cached but must be revalidated.
pub const NO_CACHE: &str = "no-cache";

/// A validated, absolute Web UI build directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebAssets {
    root: PathBuf,
}

impl WebAssets {
    /// Open an explicitly configured assets directory.
    ///
    /// Explicit configuration is strict: a missing directory or a directory
    /// without `index.html` fails startup with an actionable message.
    pub fn open(path: &Path) -> Result<Self, AppError> {
        let metadata = fs::metadata(path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                AppError::config(format!(
                    "Web UI assets directory {} does not exist; run `pnpm --dir web build` and pass `--webui-assets web/dist`",
                    path.display()
                ))
            } else {
                AppError::config(format!(
                    "cannot read Web UI assets directory {}: {err}",
                    path.display()
                ))
            }
        })?;
        if !metadata.is_dir() {
            return Err(AppError::config(format!(
                "Web UI assets path {} is not a directory",
                path.display()
            )));
        }

        let index = path.join(INDEX_FILE);
        match fs::metadata(&index) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(AppError::config(format!(
                    "Web UI assets path {} is not a file; run `pnpm --dir web build` to produce {INDEX_FILE}",
                    index.display()
                )));
            }
            Err(_) => {
                return Err(AppError::config(format!(
                    "Web UI assets directory {} does not contain {INDEX_FILE}; run `pnpm --dir web build`",
                    path.display()
                )));
            }
        }

        let root = fs::canonicalize(path).map_err(|err| {
            AppError::config(format!(
                "cannot resolve Web UI assets directory {}: {err}",
                path.display()
            ))
        })?;

        Ok(Self { root })
    }

    /// Resolve assets for a run.
    ///
    /// An explicit directory is validated strictly. Without one, debug builds
    /// use `web/dist` when it looks complete, and release builds start in
    /// API-only mode.
    pub fn discover(explicit: Option<&Path>, cwd: &Path) -> Result<Option<Self>, AppError> {
        if let Some(path) = explicit {
            return Self::open(path).map(Some);
        }

        if cfg!(debug_assertions) {
            let candidate = cwd.join("web").join("dist");
            if candidate.join(INDEX_FILE).is_file() {
                return Self::open(&candidate).map(Some);
            }
        }

        Ok(None)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Serve a GET/HEAD request, with SPA fallback for HTML navigations.
    ///
    /// A path that cannot be resolved inside the assets root is answered like a
    /// missing file: the response must not reveal how the path was rejected.
    pub async fn serve(&self, method: &Method, path: &str, accept: Option<&str>) -> Response {
        let Some(relative) = relative_path(path) else {
            return plain_not_found();
        };
        let relative = if relative.as_os_str().is_empty() {
            PathBuf::from(INDEX_FILE)
        } else {
            relative
        };

        let candidate = self.root.join(&relative);
        match tokio::fs::canonicalize(&candidate).await {
            Ok(canonical) if canonical.starts_with(&self.root) => {
                if canonical.is_dir() {
                    // Never expose a directory listing.
                    return plain_not_found();
                }
                return file_response(&canonical, &relative, method).await;
            }
            // A symlink that escapes the assets root is treated as missing.
            Ok(_) => return plain_not_found(),
            Err(_) => {}
        }

        if wants_spa_fallback(method, &relative, accept) {
            let index = self.root.join(INDEX_FILE);
            return file_response(&index, Path::new(INDEX_FILE), method).await;
        }

        plain_not_found()
    }
}

/// Whether a request path belongs to the JSON API.
///
/// `/api` and `/api/*` must never receive the SPA HTML fallback. The check
/// also decodes percent escapes so an encoded path cannot reach the fallback.
pub fn is_api_path(path: &str) -> bool {
    if path == "/api" || path.starts_with("/api/") {
        return true;
    }
    relative_path(path)
        .and_then(|relative| {
            relative
                .components()
                .next()
                .map(|component| component.as_os_str() == "api")
        })
        .unwrap_or(false)
}

/// Convert a request path into a safe relative path below the assets root.
fn relative_path(path: &str) -> Option<PathBuf> {
    let decoded = percent_decode_str(path).decode_utf8().ok()?;
    let decoded = decoded.strip_prefix('/').unwrap_or(decoded.as_ref());

    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }

    let mut relative = PathBuf::new();
    for segment in decoded.split('/') {
        match segment {
            "" | "." => continue,
            ".." => return None,
            segment => relative.push(segment),
        }
    }
    Some(relative)
}

fn wants_spa_fallback(method: &Method, relative: &Path, accept: Option<&str>) -> bool {
    if method != Method::GET && method != Method::HEAD {
        return false;
    }

    let first = relative.components().next();
    if first
        .map(|component| component.as_os_str() == "api" || component.as_os_str() == "assets")
        .unwrap_or(false)
    {
        return false;
    }

    accept.is_some_and(|value| {
        value.split(',').any(|entry| {
            entry
                .split(';')
                .next()
                .map(str::trim)
                .is_some_and(|media_type| media_type.eq_ignore_ascii_case("text/html"))
        })
    })
}

async fn file_response(path: &Path, relative: &Path, method: &Method) -> Response {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(err) => {
            return plain_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("cannot read {}: {err}", path.display()),
            );
        }
    };

    let content_type = mime_guess::from_path(relative)
        .first_or_octet_stream()
        .essence_str()
        .to_string();
    let cache_control = cache_control(relative);
    let length = bytes.len();
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(bytes)
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::CONTENT_LENGTH, length.to_string())
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(body)
        .unwrap_or_else(|_| plain_error(StatusCode::INTERNAL_SERVER_ERROR, "cannot build response"))
}

/// Cache policy for one static file.
pub fn cache_control(relative: &Path) -> &'static str {
    let path = relative.to_string_lossy().replace('\\', "/");
    if path == INDEX_FILE || path.ends_with(".html") {
        NO_STORE
    } else if path == "sw.js" || path == "manifest.webmanifest" {
        REVALIDATE
    } else if path.starts_with("assets/") {
        IMMUTABLE
    } else {
        NO_CACHE
    }
}

fn plain_not_found() -> Response {
    plain_error(StatusCode::NOT_FOUND, "not found")
}

pub(crate) fn plain_error(status: StatusCode, message: impl Into<String>) -> Response {
    let body = format!("{}\n", message.into());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, NO_STORE)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(body))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_policy_matches_the_plan() {
        assert_eq!(cache_control(Path::new(INDEX_FILE)), NO_STORE);
        assert_eq!(cache_control(Path::new("nested/page.html")), NO_STORE);
        assert_eq!(cache_control(Path::new("assets/app-abc123.js")), IMMUTABLE);
        assert_eq!(cache_control(Path::new("sw.js")), REVALIDATE);
        assert_eq!(cache_control(Path::new("manifest.webmanifest")), REVALIDATE);
        assert_eq!(cache_control(Path::new("favicon.ico")), NO_CACHE);
    }

    #[test]
    fn relative_paths_reject_traversal_and_backslashes() {
        assert_eq!(
            relative_path("/assets/app.js"),
            Some(PathBuf::from("assets/app.js"))
        );
        assert_eq!(relative_path("/../Cargo.toml"), None);
        assert_eq!(relative_path("/%2e%2e/Cargo.toml"), None);
        assert_eq!(relative_path("/assets/../../Cargo.toml"), None);
        assert_eq!(relative_path("/%2e%2e%2fCargo.toml"), None);
        assert_eq!(relative_path("/..%5cCargo.toml"), None);
        assert_eq!(
            relative_path("/./assets/./app.js"),
            Some(PathBuf::from("assets/app.js"))
        );
    }

    #[test]
    fn api_paths_are_detected_before_fallback() {
        assert!(is_api_path("/api"));
        assert!(is_api_path("/api/agent/1"));
        assert!(is_api_path("/%61pi/agent/1"));
        assert!(!is_api_path("/"));
        assert!(!is_api_path("/assets/api.js"));
        assert!(!is_api_path("/apix"));
    }
}
