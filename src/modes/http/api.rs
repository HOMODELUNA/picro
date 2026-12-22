//! The JSON API pi-web's page calls.
//!
//! Ticket 03 covers the chat loop: create a session, send a command, read its
//! state and running flag, and stream its events. Session listing, models, and
//! the optional panels belong to later tickets and answer `501` for now, so the
//! page can tell "not implemented yet" from "wrong request".

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast::error::RecvError;

use super::AppState;
use super::catalog;
use super::files;
use super::models;
use super::preferences;
use super::project;
use super::session::{self, Replay, SessionHandle};
use super::session_detail;
use crate::config::Diagnostics;
use crate::config::trust::TrustContext;
use crate::error::AppError;
use crate::modes::setup;

/// Largest command body accepted, in bytes.
///
/// The biggest legitimate command is a pasted message; a megabyte is far above
/// any prompt and far below what a stray upload would cost.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Build a success body: pi-web reads `{success: true, data}`.
pub fn success(data: Value) -> Response {
    json_response(StatusCode::OK, json!({ "success": true, "data": data }))
}

/// Build an error body: pi-web reads `{error}`.
pub fn error(status: StatusCode, message: impl Into<String>) -> Response {
    json_response(status, json!({ "error": message.into() }))
}

/// An error with pi-web's optional machine-readable `code`.
pub fn error_with_code(status: StatusCode, message: impl Into<String>, code: &str) -> Response {
    json_response(status, json!({ "error": message.into(), "code": code }))
}

/// A feature picro does not implement, in the shape the plan fixes.
///
/// `plural` selects the verb: a capability named "Subagents" needs "are not", and
/// a message that says "Subagents is not supported" reads like a bug in the
/// message rather than a deliberate boundary.
pub fn unsupported_named(feature: &str, plural: bool) -> Response {
    let verb = if plural { "are not" } else { "is not" };
    error_with_code(
        StatusCode::NOT_IMPLEMENTED,
        format!("{feature} {verb} supported by picro Web UI yet"),
        "unsupported",
    )
}

/// An `/api/*` path no route serves and no capability claims.
///
/// This is the client's mistake rather than a missing feature, so it answers 404
/// with its own code: a page that reacts to `unsupported` by hiding an entry must
/// not hide one because a URL was mistyped.
pub fn unknown_path(api_path: &str) -> Response {
    error_with_code(
        StatusCode::NOT_FOUND,
        format!("no API route matches /api/{api_path}"),
        "unknown_route",
    )
}

/// `GET /api/capabilities`: what this build supports.
pub async fn capabilities() -> Response {
    json_response(StatusCode::OK, super::capabilities::to_json())
}

pub(super) fn json_response(status: StatusCode, body: Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

/// The settings resolution every model and tool answer is built from.
///
/// Reading it touches the filesystem, so it runs on the blocking pool and is
/// cached by the registry afterwards.
async fn settings(
    state: &AppState,
) -> Result<std::sync::Arc<crate::modes::setup::PreparedBase>, Response> {
    let cli = state.cli.clone();
    let registry = state.sessions.clone();
    let built = tokio::task::spawn_blocking(move || {
        registry.settings(|| {
            let mut scoped = (*cli).clone();
            // The server itself needs no session; a settings answer is about
            // models and tools, and opening a file for it would be a side effect.
            scoped.no_session = true;
            scoped.continue_session = false;
            scoped.session = None;
            scoped.session_id = None;
            let mut diagnostics = Diagnostics::new();
            setup::prepare_base(&scoped, TrustContext::NON_INTERACTIVE, &mut diagnostics)
        })
    })
    .await;

    match built {
        Ok(Ok(base)) => Ok(base),
        Ok(Err(err)) => Err(session_error(err, None)),
        Err(err) => Err(session_error(
            AppError::runtime(format!("cannot read the settings: {err}")),
            None,
        )),
    }
}

/// Build the folder list a file request may read.
///
/// The roots are the working directories of the sessions this server knows about
/// plus its own: a request can name a path, never a root, so the set of readable
/// folders is decided by what the user opened rather than by what they asked for.
pub(super) fn file_roots(state: &AppState) -> (files::Roots, std::path::PathBuf) {
    let mut candidates = vec![state.cwd.clone()];
    for id in state.sessions.ids() {
        if let Some(handle) = state.sessions.get(&id) {
            candidates.push(handle.cwd);
        }
    }
    let roots = files::Roots::new(candidates);
    let default = state.cwd.clone();

    (roots, default)
}

/// Query for `GET /api/files/*`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct FileQuery {
    /// `list` (the default), `read`, or `meta`.
    #[serde(default)]
    kind: Option<String>,
    /// The project folder a relative path belongs to.
    ///
    /// The tree keys its entries by the path below the project it is showing, so
    /// without this the server would have to guess which root `Cargo.toml` means
    /// — and with several roots open, the guess can name a different file. The
    /// folder still has to be one the server may read.
    #[serde(default)]
    cwd: Option<String>,
}

/// `GET /api/files`: the root of the open folder.
pub async fn read_file_root(
    State(state): State<AppState>,
    Query(query): Query<FileQuery>,
) -> Response {
    read_file_at(state, String::new(), query).await
}

/// `GET /api/files/{path}`: list a directory, read a file, or describe one.
///
/// The path is decoded once here and checked against the allowed roots in the
/// files module, which is where the traversal and symlink rules live.
pub async fn read_file(
    State(state): State<AppState>,
    AxumPath(path): AxumPath<String>,
    Query(query): Query<FileQuery>,
) -> Response {
    read_file_at(state, path, query).await
}

/// The shared body of both file routes.
async fn read_file_at(state: AppState, path: String, query: FileQuery) -> Response {
    // The path is handed to the files module exactly as it arrived: the tree
    // keys its entries by the path below the open project, so a leading `/`
    // would turn `Cargo.toml` into the filesystem's own `/Cargo.toml`. The
    // resolver tries the roots and then the absolute path, which is what makes
    // both spellings work without the URL having to say which one it means.
    let requested = match percent_encoding::percent_decode_str(&path).decode_utf8() {
        Ok(decoded) => decoded.into_owned(),
        Err(_) => {
            return error_with_code(
                StatusCode::BAD_REQUEST,
                "the path is not valid UTF-8",
                "outside_roots",
            );
        }
    };
    let kind = query.kind.unwrap_or_else(|| "list".to_string());
    let download = kind == "download";
    let (mut roots, mut default) = file_roots(&state);
    if roots.is_empty() {
        return error_with_code(
            StatusCode::NOT_FOUND,
            "no folder is open for this server yet",
            "not_found",
        );
    }

    // A named project narrows the search to that folder, so a relative path
    // means "below this project" and cannot fall through to another root.
    if let Some(cwd) = query
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
    {
        match files::narrow(&roots, cwd) {
            Ok(root) => {
                roots = files::Roots::new([root.clone()]);
                default = root;
            }
            Err(refused) => return refused_response(&refused),
        }
    }

    let resolved = match files::resolve(&roots, &default, &requested) {
        Ok(resolved) => resolved,
        Err(refused) => return refused_response(&refused),
    };

    // A directory is a listing whatever the caller asked for; anything else would
    // read as an error for a path the tree legitimately asks about.
    let is_dir = resolved.path.is_dir();

    // A download is the file's own bytes, not a preview: it is streamed from the
    // disk whatever its size and type, with `Content-Disposition: attachment`,
    // and the roots check above is what keeps it inside the allowed folders.
    if download {
        return download_response(&resolved).await;
    }

    let answer = tokio::task::spawn_blocking(move || match kind.as_str() {
        "read" => files::read(&roots, &resolved).map(|contents| {
            json!({
                "path": resolved.relative,
                "kind": match contents.kind {
                    files::Kind::Text => "text",
                    files::Kind::Binary => "binary",
                },
                "text": contents.text,
                "size": contents.size,
                "language": contents.language,
            })
        }),
        "meta" => Ok(json!({
            "path": resolved.relative,
            "isDir": is_dir,
        })),
        _ if is_dir => files::list(&roots, &resolved).map(|entries| {
            json!({
                "path": resolved.relative,
                "entries": entries
                    .iter()
                    .map(|entry| json!({
                        "name": entry.name,
                        "path": entry.path,
                        "isDir": entry.is_dir,
                        "escaping": entry.escaping,
                        "size": entry.size,
                    }))
                    .collect::<Vec<_>>(),
            })
        }),
        _ => files::read(&roots, &resolved).map(|contents| {
            json!({
                "path": resolved.relative,
                "kind": match contents.kind {
                    files::Kind::Text => "text",
                    files::Kind::Binary => "binary",
                },
                "text": contents.text,
                "size": contents.size,
                "language": contents.language,
            })
        }),
    })
    .await;

    match answer {
        Ok(Ok(value)) => json_response(StatusCode::OK, value),
        Ok(Err(refused)) => refused_response(&refused),
        Err(err) => session_error(
            AppError::runtime(format!("cannot read the file: {err}")),
            None,
        ),
    }
}

/// A file's bytes as a download response.
///
/// The name the browser saves under is the file's own, encoded per RFC 5987 so a
/// non-ASCII name survives; the ASCII `filename` is a fallback for old clients.
/// The bytes go out as stored: a media type from the extension, no compression,
/// and `nosniff` so a browser cannot decide an HTML file is a document to run.
async fn download_response(resolved: &files::Resolved) -> Response {
    let metadata = match tokio::fs::metadata(&resolved.path).await {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return refused_response(&files::Refused::Missing);
        }
        Err(err) => {
            return refused_response(&files::Refused::Unreadable(err.to_string()));
        }
    };
    if metadata.is_dir() {
        return error_with_code(
            StatusCode::BAD_REQUEST,
            "a directory cannot be downloaded",
            "not_a_file",
        );
    }

    let file = match tokio::fs::File::open(&resolved.path).await {
        Ok(file) => file,
        Err(err) => return refused_response(&files::Refused::Unreadable(err.to_string())),
    };

    let content_type = mime_guess::from_path(&resolved.path)
        .first_or_octet_stream()
        .essence_str()
        .to_string();
    let name = resolved
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    let length = metadata.len();

    let stream = reader_stream(file);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, length.to_string())
        .header(
            header::CONTENT_DISPOSITION,
            content_disposition("attachment", &name, "download"),
        )
        // `no-transform` keeps a proxy from re-compressing the bytes: a media
        // file served gzipped would not play.
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| {
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cannot build the response",
            )
        })
}

/// A file's bytes as a stream, chunk by chunk.
///
/// Reading through a stream is what keeps a large download out of the server's
/// memory: the file is read at the rate the browser takes it.
fn reader_stream(
    file: tokio::fs::File,
) -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    futures::stream::unfold(file, |mut file| async move {
        // 64 KiB is one chunk a disk delivers without splitting it.
        let mut buffer = vec![0u8; 64 * 1024];
        match tokio::io::AsyncReadExt::read(&mut file, &mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok(Bytes::from(buffer)), file))
            }
            Err(err) => Some((Err(err), file)),
        }
    })
}

/// A `Content-Disposition` header naming `file_name`.
///
/// An ASCII `filename` for old clients, plus the exact name as UTF-8 in
/// `filename*`, which is what every current browser reads.
fn content_disposition(disposition: &str, file_name: &str, fallback: &str) -> String {
    let ascii: String = file_name
        .chars()
        .map(|ch| {
            if (' '..='~').contains(&ch) && !matches!(ch, '"' | '\\' | ';') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let ascii = if ascii.is_empty() {
        fallback.to_string()
    } else {
        ascii
    };
    // RFC 5987 percent-encoding: everything outside the unreserved set is
    // escaped, so the header carries only ASCII whatever the name contains.
    let encoded =
        percent_encoding::utf8_percent_encode(file_name, percent_encoding::NON_ALPHANUMERIC);
    format!("{disposition}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// The HTTP answer for a refusal.
fn refused_response(refused: &files::Refused) -> Response {
    let status = match refused {
        files::Refused::Missing => StatusCode::NOT_FOUND,
        files::Refused::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
        files::Refused::OutsideRoots | files::Refused::EscapingLink => StatusCode::FORBIDDEN,
        files::Refused::Unreadable(_) => StatusCode::BAD_REQUEST,
    };
    error_with_code(status, refused.message(), refused.code())
}

/// `GET /api/file-index`: the file tree of the open folder.
pub async fn file_index(State(state): State<AppState>) -> Response {
    let root = state.cwd.clone();
    let walked = tokio::task::spawn_blocking(move || files::index(&root)).await;
    match walked {
        Ok(entries) => json_response(
            StatusCode::OK,
            json!({
                "root": state.cwd.display().to_string(),
                "entries": entries,
                // A tree cut short is reported, so the page can say so instead of
                // showing an incomplete project as if it were whole.
                "truncated": entries.len() >= files::MAX_INDEX_ENTRIES,
            }),
        ),
        Err(err) => session_error(
            AppError::runtime(format!("cannot index the folder: {err}")),
            None,
        ),
    }
}

/// Query for the settings routes.
#[derive(Debug, Default, serde::Deserialize)]
pub struct SettingsQuery {
    /// `user` (the default) or `project`.
    #[serde(default)]
    scope: Option<String>,
    /// The project folder a `project` write targets.
    #[serde(default)]
    cwd: Option<String>,
}

/// `GET /api/settings`: the preferences a client may read and change.
pub async fn read_settings(
    State(state): State<AppState>,
    Query(query): Query<SettingsQuery>,
) -> Response {
    let scope = match preferences::Scope::parse(query.scope.as_deref()) {
        Ok(scope) => scope,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let project = query.cwd.map(std::path::PathBuf::from);

    let agent_dir = state.agent_dir.clone();
    let read = tokio::task::spawn_blocking(move || {
        preferences::read(&agent_dir, scope, project.as_deref())
    })
    .await;

    match read {
        Ok(Ok(value)) => json_response(StatusCode::OK, value),
        Ok(Err(message)) => error(StatusCode::BAD_REQUEST, message),
        Err(err) => session_error(
            AppError::runtime(format!("cannot read the settings: {err}")),
            None,
        ),
    }
}

/// `PUT /api/settings`: change one or more preferences.
///
/// The body is the change set, not the whole file: a client that only knows about
/// the theme cannot clear the shell configuration. Values that do not survive a
/// round trip through picro's own parser are refused before the file is touched.
pub async fn write_settings(
    State(state): State<AppState>,
    Query(query): Query<SettingsQuery>,
    body: Bytes,
) -> Response {
    let scope = match preferences::Scope::parse(query.scope.as_deref()) {
        Ok(scope) => scope,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let changes = match parse_body(&body) {
        Ok(changes) => changes,
        Err(response) => return response,
    };
    let project = query.cwd.map(std::path::PathBuf::from);

    let agent_dir = state.agent_dir.clone();
    let written = tokio::task::spawn_blocking(move || {
        preferences::write(&agent_dir, scope, project.as_deref(), &changes)
    })
    .await;

    match written {
        Ok(Ok(value)) => json_response(StatusCode::OK, value),
        // A rejected value is the client's fault; a failed write is not.
        Ok(Err(message)) => error(StatusCode::BAD_REQUEST, message),
        Err(err) => session_error(
            AppError::runtime(format!("cannot write the settings: {err}")),
            None,
        ),
    }
}

/// `POST /api/cwd/validate`: check a candidate working directory.
///
/// The page uses this before creating a session, so a folder that does not exist
/// is refused with a reason instead of failing when the session starts.
pub async fn validate_cwd(State(state): State<AppState>, body: Bytes) -> Response {
    let body = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let requested = body.get("cwd").and_then(Value::as_str).unwrap_or_default();
    let base = state.cwd.clone();

    match project::check(requested, &base) {
        Ok(found) => json_response(
            StatusCode::OK,
            json!({
                "cwd": found.resolved.display().to_string(),
                "requested": found.requested,
            }),
        ),
        Err(rejected) => error_with_code(
            StatusCode::BAD_REQUEST,
            rejected.message(requested),
            rejected.code(),
        ),
    }
}

/// Query for the project routes: the folder to look at.
#[derive(Debug, Default, serde::Deserialize)]
pub struct ProjectQuery {
    #[serde(default)]
    cwd: Option<String>,
}

/// `GET /api/project-trust?cwd=`: what a folder needs and what was decided.
pub async fn project_trust(
    State(state): State<AppState>,
    Query(query): Query<ProjectQuery>,
) -> Response {
    let requested = query.cwd.unwrap_or_default();
    let Ok(found) = project::check(&requested, &state.cwd) else {
        return error_with_code(
            StatusCode::BAD_REQUEST,
            project::Rejected::Missing.message(&requested),
            "cwd_missing",
        );
    };

    let state_clone = state.clone();
    let cwd = found.resolved.clone();
    let status = tokio::task::spawn_blocking(move || {
        let default =
            crate::config::settings::load(&state_clone.agent_dir, &mut Diagnostics::new())
                .map(|settings| settings.default_project_trust)
                .unwrap_or_default();
        project::status(&state_clone.agent_dir, &cwd, default)
    })
    .await;

    match status {
        Ok(status) => json_response(StatusCode::OK, status.to_json()),
        Err(err) => session_error(
            AppError::runtime(format!("cannot read the trust store: {err}")),
            None,
        ),
    }
}

/// `POST /api/project-trust`: record a trust decision.
///
/// The body names the folder and `trusted`; nothing is trusted without this
/// request, so opening the page can never trust a project.
pub async fn set_project_trust(State(state): State<AppState>, body: Bytes) -> Response {
    let body = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let requested = body.get("cwd").and_then(Value::as_str).unwrap_or_default();
    let trusted = match body.get("trusted") {
        Some(Value::Bool(trusted)) => *trusted,
        Some(_) => {
            return error(StatusCode::BAD_REQUEST, "`trusted` must be a boolean");
        }
        None => {
            return error(StatusCode::BAD_REQUEST, "`trusted` is required");
        }
    };

    let Ok(found) = project::check(requested, &state.cwd) else {
        return error_with_code(
            StatusCode::BAD_REQUEST,
            project::Rejected::Missing.message(requested),
            "cwd_missing",
        );
    };

    let agent_dir = state.agent_dir.clone();
    let resolved = found.resolved.clone();
    let status =
        tokio::task::spawn_blocking(move || project::set_trusted(&agent_dir, &resolved, trusted))
            .await;

    match status {
        Ok(Ok(status)) => json_response(StatusCode::OK, status.to_json()),
        Ok(Err(message)) => error_with_code(StatusCode::CONFLICT, message, "trust_not_required"),
        Err(err) => session_error(
            AppError::runtime(format!("cannot record the trust decision: {err}")),
            None,
        ),
    }
}

/// `GET /api/home`: the home directory, for the folder picker.
pub async fn home_directory() -> Response {
    match project::home() {
        Some(home) => json_response(
            StatusCode::OK,
            json!({ "home": home.display().to_string() }),
        ),
        None => error(StatusCode::NOT_FOUND, "this system has no home directory"),
    }
}

/// `GET /api/default-cwd`: where a new session starts without a choice.
pub async fn default_cwd(State(state): State<AppState>) -> Response {
    json_response(
        StatusCode::OK,
        json!({ "cwd": state.cwd.display().to_string() }),
    )
}

/// `GET /api/models`: the models a session may switch between.
pub async fn list_models(State(state): State<AppState>) -> Response {
    let base = match settings(&state).await {
        Ok(base) => base,
        Err(response) => return response,
    };
    json_response(StatusCode::OK, models::models(&base))
}

/// `GET /api/models/default`: the default model and thinking level.
pub async fn default_model(State(state): State<AppState>) -> Response {
    let base = match settings(&state).await {
        Ok(base) => base,
        Err(response) => return response,
    };
    let (model, thinking) = models::defaults(&base);
    json_response(
        StatusCode::OK,
        json!({ "model": model, "thinkingLevel": thinking }),
    )
}

/// `GET /api/models/enabled`: the models `--models` or `enabledModels` allow.
///
/// picro narrows `models` when it resolves them, so this is the same list the
/// selector shows, plus the scope flag the page uses to explain the narrowing.
pub async fn enabled_models(State(state): State<AppState>) -> Response {
    let base = match settings(&state).await {
        Ok(base) => base,
        Err(response) => return response,
    };
    json_response(
        StatusCode::OK,
        json!({
            "models": base.models.iter().map(models::model_entry).collect::<Vec<_>>(),
            "scoped": base.cli.models.is_some(),
        }),
    )
}

/// `GET /api/tools/settings`: the tool selection the next turn will use.
pub async fn tool_settings(State(state): State<AppState>) -> Response {
    let base = match settings(&state).await {
        Ok(base) => base,
        Err(response) => return response,
    };
    json_response(StatusCode::OK, models::tools(&base))
}

/// Query for `GET /api/sessions`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct SessionsQuery {
    /// Return the short shape the sidebar paints first.
    #[serde(default)]
    summary: Option<String>,
}

impl SessionsQuery {
    fn wants_summary(&self) -> bool {
        matches!(self.summary.as_deref(), Some("1") | Some("true"))
    }
}

/// Query for `GET /api/sessions/:id/context`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct ContextQuery {
    /// The oldest entry the caller already has; the page ends just before it.
    #[serde(default)]
    before: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /api/sessions`: every session, grouped by project.
///
/// Reading the catalog touches the filesystem for every session file, so it runs
/// on the blocking pool rather than stalling the server's runtime. Files that
/// have not changed since the last poll are answered from the cache: the page
/// asks every five seconds, and a session file only changes when somebody talks
/// to it.
pub async fn sessions(
    State(state): State<AppState>,
    Query(query): Query<SessionsQuery>,
) -> Response {
    let summary = query.wants_summary();
    let scanning = state.clone();

    let catalog = tokio::task::spawn_blocking(move || scanning.catalog()).await;

    let catalog = match catalog {
        Ok(catalog) => catalog,
        Err(err) => {
            return session_error(
                AppError::runtime(format!("cannot scan the session directory: {err}")),
                None,
            );
        }
    };

    // Sessions with a live actor are merged in. A new session writes no file
    // until its first conversation message, so a live actor whose file is not
    // on disk yet is listed from the handle: the sidebar still has to show the
    // session the page just opened.
    let live = state.sessions.ids();
    let running = state.sessions.running();
    let on_disk = catalog
        .sessions
        .iter()
        .map(|session| session.id.clone())
        .collect::<Vec<_>>();

    let mut sessions = catalog
        .sessions
        .iter()
        .map(|session| {
            let mut value = if summary {
                session.to_summary_json()
            } else {
                session.to_json()
            };
            if let Value::Object(map) = &mut value {
                map.insert(
                    "running".to_string(),
                    Value::Bool(running.contains(&session.id)),
                );
                map.insert("live".to_string(), Value::Bool(live.contains(&session.id)));
            }
            value
        })
        .collect::<Vec<_>>();

    for id in &live {
        if on_disk.contains(id) {
            continue;
        }
        let Some(handle) = state.sessions.get(id) else {
            continue;
        };
        let info = catalog::SessionInfo::live_unwritten(
            id,
            handle.file.clone().unwrap_or_default(),
            &handle.cwd.display().to_string(),
            handle.name.as_deref(),
        );
        let mut value = if summary {
            info.to_summary_json()
        } else {
            info.to_json()
        };
        if let Value::Object(map) = &mut value {
            map.insert("running".to_string(), Value::Bool(running.contains(id)));
            map.insert("live".to_string(), Value::Bool(true));
            // Not on disk yet: the page knows the row is a session it opened.
            map.insert("transient".to_string(), Value::Bool(true));
        }
        sessions.insert(0, value);
    }

    let broken = catalog
        .broken
        .iter()
        .map(|broken| {
            json!({
                "path": broken.path.display().to_string(),
                "error": broken.error,
            })
        })
        .collect::<Vec<_>>();

    json_response(
        StatusCode::OK,
        json!({
            "sessions": sessions,
            "broken": broken,
            "runningSessionIds": running,
            "sessionListVersion": catalog.version(),
        }),
    )
}

/// `DELETE /api/sessions/:id`: remove a session file.
///
/// The session is shut down first when this server holds it: its actor keeps an
/// exclusive lock on the file, so unlinking it without closing the actor would
/// leave a running turn writing to a file nobody can open again. A session that
/// runs in another process (the TUI, `pi`, a second picro) is refused with `409`
/// rather than deleted out from under it — `session_busy` tells the page the row
/// is real and its owner is alive.
///
/// The answer is pi-web's: `{ok: true}`, and `404` for an id with no file. The
/// delete is by file, so a session id that names nothing never removes anything.
pub async fn delete_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let stored = match resolve_stored(&state, &id, "request_failed") {
        Ok(stored) => stored,
        Err(response) => return response,
    };

    // A session this server has open is closed first: its actor holds an
    // exclusive lock on the file and would keep writing to an unlinked inode.
    if let Some(handle) = state.sessions.get(&id) {
        if handle.is_running() {
            return error_with_code(
                StatusCode::CONFLICT,
                "this session is running a turn; stop it before deleting",
                "session_running",
            );
        }
        handle.close();
        state.sessions.forget(&id);
        // Dropping our own handle drops the last command sender, which is what
        // ends the actor's loop; the lock below waits for its thread to let go.
        drop(handle);
    }

    let path = stored.path;
    let removed = tokio::task::spawn_blocking(move || -> Result<(), DeleteFailure> {
        // Another picro, the TUI or `pi` may hold the file's lock. Taking the
        // lock ourselves is how that is noticed: the session is alive somewhere
        // else, and unlinking it would pull the file out from under a run that
        // is still appending to it. An actor this server just closed releases
        // the lock on its own thread, so the attempt is retried briefly before
        // the holder is called someone else.
        let mut locked = None;
        for attempt in 0..40 {
            match crate::session::store::Store::open(&path) {
                Ok(store) => {
                    locked = Some(store);
                    break;
                }
                Err(err) => {
                    if attempt == 39 {
                        return Err(DeleteFailure::Busy(err.to_string()));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
        drop(locked);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            // A file that vanished between the scan and the unlink is not an
            // error: the row the user asked to delete is gone.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(DeleteFailure::Busy(format!(
                "cannot delete the session file: {err}"
            ))),
        }
    })
    .await;

    match removed {
        Ok(Ok(())) => json_response(StatusCode::OK, json!({ "ok": true })),
        Ok(Err(DeleteFailure::Busy(message))) => {
            error_with_code(StatusCode::CONFLICT, message, "session_busy")
        }
        Err(err) => session_error(
            AppError::runtime(format!("cannot delete the session: {err}")),
            None,
        ),
    }
}

/// Why a session file could not be removed.
enum DeleteFailure {
    /// Another process holds the session, or the file could not be removed.
    Busy(String),
}

/// `GET /api/sessions/:id`: one session with its newest window of messages.
pub async fn session_detail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let path = match resolve(&state, &id) {
        Ok(path) => path,
        Err(response) => return response,
    };
    let loaded = tokio::task::spawn_blocking(move || {
        session_detail::load(&path, None, session_detail::DEFAULT_PAGE)
    })
    .await;

    match loaded {
        Ok(Ok(loaded)) => json_response(StatusCode::OK, loaded.to_json()),
        Ok(Err(message)) => session_unreadable(&id, &message),
        Err(err) => session_error(
            AppError::runtime(format!("cannot read the session: {err}")),
            None,
        ),
    }
}

/// `GET /api/sessions/:id/context`: a window of messages, newest first.
pub async fn session_context(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ContextQuery>,
) -> Response {
    let path = match resolve(&state, &id) {
        Ok(path) => path,
        Err(response) => return response,
    };
    let before = query.before.filter(|value| !value.is_empty());
    let limit = query.limit.unwrap_or(session_detail::DEFAULT_PAGE);

    let loaded =
        tokio::task::spawn_blocking(move || session_detail::load(&path, before.as_deref(), limit))
            .await;

    match loaded {
        Ok(Ok(loaded)) => json_response(StatusCode::OK, loaded.context_json()),
        Ok(Err(message)) => session_unreadable(&id, &message),
        Err(err) => session_error(
            AppError::runtime(format!("cannot read the session: {err}")),
            None,
        ),
    }
}

/// Find the file behind a session id.
///
/// The catalog is the only authority: a caller-supplied id is a session id, never
/// a path, so no request can read a file outside the session directories.
fn resolve(state: &AppState, id: &str) -> Result<std::path::PathBuf, Response> {
    resolve_stored(state, id, "request_failed").map(|stored| stored.path)
}

/// A stored session: its file, and the folder it was opened in.
struct Stored {
    path: std::path::PathBuf,
    cwd: String,
}

/// Find a stored session by id, with the working directory its header records.
fn resolve_stored(state: &AppState, id: &str, code: &'static str) -> Result<Stored, Response> {
    let catalog = state.catalog();
    if let Some(session) = catalog.sessions.iter().find(|session| session.id == id) {
        return Ok(Stored {
            path: session.path.clone(),
            cwd: session.cwd.clone(),
        });
    }
    if let Some(broken) = catalog.broken.iter().find(|broken| {
        broken
            .path
            .file_stem()
            .is_some_and(|stem| stem.to_string_lossy().contains(id))
    }) {
        return Err(session_unreadable(id, &broken.error.clone()));
    }
    Err(error_with_code(
        StatusCode::NOT_FOUND,
        "Session not found",
        code,
    ))
}

/// The actor behind a session id, started from its file when it has none.
///
/// A session lives on disk long after its actor stopped, and the page reopens one
/// by id alone: switching to it in the sidebar, reloading the tab, or following a
/// link. Without this, a reopened session had working history and a dead chat:
/// the event stream answered `404` and `prompt` was refused, which the page could
/// only report as "Session not found".
///
/// The stored session's own `cwd` is used, not the server's: a session belongs to
/// the project it was started in, and its file records it.
///
/// `code` labels the 404 for a session that exists nowhere; a prompt is refused
/// with its own `prompt_rejected`, so the page can tell a lost session from a
/// failed turn.
async fn agent_handle(
    state: &AppState,
    id: &str,
    code: &'static str,
) -> Result<SessionHandle, Response> {
    if let Some(handle) = state.sessions.get(id) {
        return Ok(handle);
    }
    let stored = resolve_stored(state, id, code)?;
    let cwd = std::path::PathBuf::from(&stored.cwd);
    if !cwd.is_dir() {
        return Err(error_with_code(
            StatusCode::CONFLICT,
            format!("the session's folder does not exist: {}", cwd.display()),
            "cwd_missing",
        ));
    }

    let opened = state
        .sessions
        .open_or_start(id, || session::Open {
            cli: &state.cli,
            provider: state.provider.clone(),
            file: Some(stored.path.clone()),
            cwd: Some(cwd.clone()),
            idle_timeout: state.idle_timeout,
        })
        .await;

    match opened {
        Ok(handle) => Ok(handle),
        // Another picro process, or the TUI, holds the file: the session exists
        // and is running, just not here, so the reason is worth stating.
        Err(err) => Err(error_with_code(
            StatusCode::CONFLICT,
            err.to_string(),
            "session_busy",
        )),
    }
}

/// A session file that exists but cannot be read.
fn session_unreadable(id: &str, message: &str) -> Response {
    error_with_code(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("cannot read session {id}: {message}"),
        "session_unreadable",
    )
}

/// `GET /api/agent/running`: the sessions with a turn in progress.
pub async fn running(State(state): State<AppState>) -> Response {
    json_response(
        StatusCode::OK,
        json!({
            "runningSessionIds": state.sessions.running(),
            "awaitingInputSessionIds": [],
            "completionNotificationSuppressedSessionIds": [],
            "subagentsActiveSessionIds": [],
            "serverNow": crate::session::now_ms(),
        }),
    )
}

/// `POST /api/agent/new`: open a session and optionally send its first command.
///
/// The body carries `cwd` plus one command, which is how pi-web's page creates a
/// session and prompts it in one request. `type: "ensure_session"` only opens
/// the session, so the page can read its commands before the first message.
pub async fn new_session(State(state): State<AppState>, body: Bytes) -> Response {
    let body = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };

    let cwd = match body.get("cwd").and_then(Value::as_str) {
        Some(cwd) if !cwd.trim().is_empty() => std::path::PathBuf::from(cwd),
        _ => {
            return error_with_code(
                StatusCode::BAD_REQUEST,
                "cwd is required",
                prompt_rejected(&body),
            );
        }
    };
    if !cwd.is_dir() {
        return error_with_code(
            StatusCode::BAD_REQUEST,
            format!("working directory does not exist: {}", cwd.display()),
            prompt_rejected(&body),
        );
    }

    let command = match command_of(&body) {
        Ok(command) => command,
        Err(response) => return response,
    };

    let opened = match session::start(
        &state.sessions,
        session::Open {
            cli: &state.cli,
            provider: state.provider.clone(),
            file: None,
            cwd: Some(cwd),
            idle_timeout: state.idle_timeout,
        },
    )
    .await
    {
        Ok(handle) => handle,
        Err(err) => return session_error(err, Some(&body)),
    };

    let state_value = match opened.send("get_state", Map::new()).await {
        Ok(response) => match response.result {
            Ok(data) => data,
            Err(message) => {
                return error_with_code(StatusCode::BAD_REQUEST, message, prompt_rejected(&body));
            }
        },
        Err(err) => return session_error(err, Some(&body)),
    };

    let model = state_value.get("model").cloned().unwrap_or(Value::Null);
    let thinking = state_value
        .get("thinkingLevel")
        .cloned()
        .unwrap_or(Value::Null);

    if command.is_none() {
        return json_response(
            StatusCode::OK,
            json!({
                "success": true,
                "sessionId": opened.id,
                "data": Value::Null,
                "model": model,
                "thinkingLevel": thinking,
            }),
        );
    }

    let (name, fields) = command.expect("checked above");
    let data = match opened.send(&name, fields).await {
        Ok(response) => match response.result {
            Ok(data) => data,
            Err(message) => {
                return error_with_code(StatusCode::BAD_REQUEST, message, prompt_rejected(&body));
            }
        },
        Err(err) => return session_error(err, Some(&body)),
    };

    json_response(
        StatusCode::OK,
        json!({
            "success": true,
            "sessionId": opened.id,
            "data": data,
            "model": model,
            "thinkingLevel": thinking,
        }),
    )
}

/// `POST /api/agent/:id`: send one command to a session.
pub async fn command(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let body = match parse_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (name, fields) = match command_of(&body) {
        Ok(Some(command)) => command,
        Ok(None) => {
            return error(
                StatusCode::BAD_REQUEST,
                "a command type is required, for example \"prompt\"",
            );
        }
        Err(response) => return response,
    };

    let handle = match agent_handle(&state, &id, prompt_rejected(&body)).await {
        Ok(handle) => handle,
        Err(response) => return response,
    };

    match handle.send(&name, fields).await {
        Ok(response) => match response.result {
            Ok(data) => success(data),
            // The control layer refused the command; pi-web reads the message.
            Err(message) => {
                error_with_code(StatusCode::BAD_REQUEST, message, prompt_rejected(&body))
            }
        },
        Err(err) => session_error(err, Some(&body)),
    }
}

/// `GET /api/agent/:id`: the session's state.
pub async fn state(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    // A page polls a stored session before it prompts it, so this route reopens
    // one as well: `running: false` for a session that merely has no actor yet
    // told the page the session was gone.
    let Some(handle) = agent_handle(&state, &id, "request_failed").await.ok() else {
        return json_response(StatusCode::OK, json!({ "running": false }));
    };

    match handle.send("get_state", Map::new()).await {
        Ok(response) => match response.result {
            Ok(mut data) => {
                // The system prompt is large and a status poll does not need
                // it; pi-web asks for it explicitly when it does.
                if let Value::Object(map) = &mut data {
                    map.remove("systemPrompt");
                }
                json_response(StatusCode::OK, json!({ "running": true, "state": data }))
            }
            Err(message) => error(StatusCode::BAD_REQUEST, message),
        },
        Err(err) => session_error(err, None),
    }
}

/// `POST /api/agent/:id/lease`: renew the session's idle deadline.
///
/// A page renews the session it has selected, whether or not it holds the event
/// stream, so a session a user is reading is never reaped. The reply says what is
/// running, which lets a hidden page reopen the stream only when there is
/// something to see. A lease never starts an actor: a session that is not open
/// answers `success: false` with `running: false`, and the next prompt opens it.
pub async fn lease(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let Some(handle) = state.sessions.get(&id) else {
        return json_response(
            StatusCode::OK,
            json!({ "success": true, "running": false, "awaitingInput": false, "subagentsActive": false }),
        );
    };
    handle.touch();
    json_response(
        StatusCode::OK,
        json!({
            "success": true,
            "running": handle.is_running(),
            // picro has no extension dialogs or subagents to wait for.
            "awaitingInput": false,
            "subagentsActive": false,
        }),
    )
}

/// `GET /api/agent/:id/events`: the session's event stream.
///
/// The stream outlives the request that opened it only as long as the client
/// keeps reading: dropping this response drops the subscription. The turn keeps
/// running either way, because it belongs to the actor, not to the stream.
pub async fn events(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    // Reloading the page reconnects to a session that is on disk and may have no
    // actor: answering 404 would stop `EventSource`, which is what made a
    // reopened session look dead. The stream is the page's only live channel,
    // so it opens the session rather than reporting it missing.
    let handle = match agent_handle(&state, &id, "request_failed").await {
        Ok(handle) => handle,
        Err(response) => return response,
    };
    let subscriber = handle.events();
    let session_id = handle.id.clone();
    let streaming = handle.is_running();
    let replay = handle.replay();

    let stream = futures::stream::unfold(
        StreamState {
            subscriber,
            session_id,
            streaming,
            replay,
            started: false,
            heartbeat: tokio::time::interval(super::sse::heartbeat_interval()),
            events: Vec::new(),
            lagged: false,
        },
        |mut state| async move {
            state
                .next_chunk()
                .await
                .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), state))
        },
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        // `no-transform` keeps a proxy from buffering or rewriting the stream.
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header(header::CONNECTION, "keep-alive")
        .header("X-Accel-Buffering", "no")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "cannot open the stream"))
}

/// Per-stream state while the client is connected.
struct StreamState {
    subscriber: tokio::sync::broadcast::Receiver<Arc<Value>>,
    session_id: String,
    /// Whether a turn was running when the stream opened.
    streaming: bool,
    /// What to replay right after `connected`.
    replay: Replay,
    /// Whether the opening comment and `connected` went out.
    started: bool,
    heartbeat: tokio::time::Interval,
    /// Chunks ready to write, so one wakeup can carry a batch.
    events: Vec<String>,
    lagged: bool,
}

impl StreamState {
    /// The next chunk to write, or `None` when the stream must end.
    async fn next_chunk(&mut self) -> Option<String> {
        if !self.started {
            self.started = true;
            let connected = super::sse::connected(&self.session_id, self.streaming);
            self.events
                .push(super::sse::opening_comment() + &super::sse::frame(&connected));

            // A stream opening mid-turn has missed what it cannot rebuild: the
            // cards of calls still running and the reply being streamed. They go
            // out before the live events, so the page's transcript stays in step.
            for tool in &self.replay.tools {
                self.events.push(super::sse::frame(tool));
            }
            if let Some(message) = &self.replay.streaming {
                self.events.push(super::sse::frame(&json!({
                    "type": "message_start",
                    "message": message,
                })));
            }
        }
        if !self.events.is_empty() {
            return Some(self.events.drain(..).collect());
        }

        // A reader that fell too far behind is told to reconnect rather than
        // served a transcript with a hole in it.
        if self.lagged {
            return Some(self.ending_frame("the client fell behind; reconnect"));
        }

        loop {
            tokio::select! {
                received = self.subscriber.recv() => match received {
                    Ok(record) => {
                        let Some(event) = super::sse::wire_event((*record).clone()) else {
                            continue;
                        };
                        self.events.push(super::sse::frame(&event));
                        self.drain_ready();
                        return Some(self.events.drain(..).collect());
                    }
                    Err(RecvError::Lagged(missed)) => {
                        self.lagged = true;
                        return Some(self.ending_frame(&format!(
                            "the client missed {missed} events; reconnect"
                        )));
                    }
                    Err(RecvError::Closed) => {
                        return Some(self.ending_frame("the session ended"));
                    }
                },
                _ = self.heartbeat.tick() => {
                    return Some(super::sse::frame(&json!({ "type": "heartbeat" })));
                }
            }
        }
    }

    /// Collect events that already arrived, without waiting for more.
    fn drain_ready(&mut self) {
        while let Ok(record) = self.subscriber.try_recv() {
            if let Some(event) = super::sse::wire_event((*record).clone()) {
                self.events.push(super::sse::frame(&event));
            }
        }
    }

    /// The last frame of a stream that is ending, in pi-web's vocabulary.
    fn ending_frame(&self, reason: &str) -> String {
        super::sse::frame(&json!({
            "type": "session_ended",
            "sessionId": self.session_id,
            "reason": reason,
        }))
    }
}

/// Read a JSON object body, answering `{error}` when it is not one.
fn parse_body(bytes: &Bytes) -> Result<Map<String, Value>, Response> {
    if bytes.len() > MAX_BODY_BYTES {
        return Err(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("request body exceeds {MAX_BODY_BYTES} bytes"),
        ));
    }
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "Request body must be JSON"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(error(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object",
        )),
    }
}

/// Read a request body as a JSON object.
///
/// The terminal routes take the same envelope rules as the agent ones, so the
/// two cannot drift into different answers for the same malformed body.
pub(super) fn read_json_body(bytes: &Bytes) -> Result<Map<String, Value>, Response> {
    parse_body(bytes)
}

/// A command name with the fields the control layer dispatches.
type Command = (String, Map<String, Value>);

/// The command a request body carries, if any.
///
/// `cwd` and the session-selection fields are request metadata, not part of the
/// command the control layer dispatches.
fn command_of(body: &Map<String, Value>) -> Result<Option<Command>, Response> {
    let Some(Value::String(name)) = body.get("type") else {
        return match body.get("type") {
            None => Ok(None),
            Some(_) => Err(error(
                StatusCode::BAD_REQUEST,
                "the command type must be a string",
            )),
        };
    };
    if name == "ensure_session" {
        // Not a command: it only opens the session.
        return Ok(None);
    }

    // Only the fields a prompt's creation request carries as metadata are
    // dropped. The same names are command arguments for other commands —
    // `set_model` takes `provider`/`modelId`, `set_tools` takes `toolNames` —
    // so the removal is keyed on the command, not on the field.
    let metadata: &[&str] = match name.as_str() {
        "prompt" | "encode_session" => {
            &["cwd", "provider", "modelId", "thinkingLevel", "toolNames"]
        }
        _ => &["cwd"],
    };

    let mut fields = Map::new();
    for (key, value) in body {
        if key == "type" || key == "id" || metadata.contains(&key.as_str()) {
            continue;
        }
        fields.insert(key.clone(), value.clone());
    }
    Ok(Some((name.clone(), fields)))
}

/// `code` field for a prompt that never reached the agent.
///
/// pi-web reads it to tell a rejected prompt from a failed one, which decides
/// whether the page may retry the message.
fn prompt_rejected(body: &Map<String, Value>) -> &'static str {
    if body.get("type").and_then(Value::as_str) == Some("prompt") {
        "prompt_rejected"
    } else {
        "request_failed"
    }
}

fn session_error(err: AppError, body: Option<&Map<String, Value>>) -> Response {
    let code = body.map_or("request_failed", prompt_rejected);
    error_with_code(StatusCode::INTERNAL_SERVER_ERROR, err.to_string(), code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_must_be_json_objects() {
        assert!(parse_body(&Bytes::from_static(b"{\"type\":\"prompt\"}")).is_ok());
        assert!(parse_body(&Bytes::from_static(b"[1,2]")).is_err());
        assert!(parse_body(&Bytes::from_static(b"not json")).is_err());
    }

    #[test]
    fn an_oversized_body_is_refused_before_parsing() {
        let big = Bytes::from(vec![b'{'; MAX_BODY_BYTES + 1]);
        let response = parse_body(&big).unwrap_err();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn session_metadata_is_not_part_of_the_command() {
        let body = serde_json::from_str::<Value>(
            r#"{"cwd":"/tmp","type":"prompt","message":"hi","id":"x","provider":"p","modelId":"m"}"#,
        )
        .unwrap();
        let body = body.as_object().unwrap().clone();
        let (name, fields) = command_of(&body).unwrap().unwrap();
        assert_eq!(name, "prompt");
        assert_eq!(fields.get("message").unwrap(), &json!("hi"));
        assert!(fields.get("cwd").is_none());
        assert!(fields.get("id").is_none());
        assert!(fields.get("provider").is_none());
    }

    #[test]
    fn ensure_session_is_not_a_command() {
        let body =
            serde_json::from_str::<Value>(r#"{"cwd":"/tmp","type":"ensure_session"}"#).unwrap();
        let body = body.as_object().unwrap().clone();
        assert!(command_of(&body).unwrap().is_none());
    }

    #[test]
    fn a_missing_type_means_no_command_but_a_wrong_type_is_refused() {
        let body = serde_json::from_str::<Value>(r#"{"cwd":"/tmp"}"#).unwrap();
        assert!(command_of(body.as_object().unwrap()).unwrap().is_none());

        let body = serde_json::from_str::<Value>(r#"{"type":5}"#).unwrap();
        assert!(command_of(body.as_object().unwrap()).is_err());
    }

    #[test]
    fn a_rejected_prompt_is_marked_so_the_page_may_retry() {
        let prompt = serde_json::from_str::<Value>(r#"{"type":"prompt"}"#).unwrap();
        assert_eq!(
            prompt_rejected(prompt.as_object().unwrap()),
            "prompt_rejected"
        );

        let other = serde_json::from_str::<Value>(r#"{"type":"abort"}"#).unwrap();
        assert_eq!(
            prompt_rejected(other.as_object().unwrap()),
            "request_failed"
        );
    }

    #[test]
    fn errors_carry_the_pi_web_shape() {
        let response = error(StatusCode::NOT_FOUND, "Session not found");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );

        let response = unsupported_named("The terminal", false);
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);

        // A plural name gets a plural verb, so the message reads as English.
        let response = unsupported_named("Subagents", true);
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    }
}
