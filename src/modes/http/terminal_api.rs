//! The terminal routes: create a shell, type into it, read what it prints.
//!
//! The shapes follow pi-web's `/api/terminal`, so the page's terminal client and
//! the panel built for it work without translation:
//!
//! - `POST /api/terminal` starts a shell and answers `{id}`;
//! - `GET /api/terminal/:id` reports the folder it runs in;
//! - `POST /api/terminal/:id` takes `{type: "input" | "resize"}`;
//! - `DELETE /api/terminal/:id` closes it;
//! - `GET /api/terminal/:id/events` streams `output`, `exit`, and `closed`.
//!
//! Two rules shape the code. A terminal is a shell on the user's machine, so it
//! may only start in a folder this server is allowed to read — the same roots the
//! file explorer uses. And output must not be able to stall a chat turn: each
//! terminal publishes on its own bounded channel and its own SSE task, so a page
//! that stops reading loses its own stream and nothing else.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use super::AppState;
use super::api;
use super::sse;
use super::terminal::{self, Event, Registry, Terminal};
use crate::error::AppError;

/// The heartbeat interval, with `PICRO_WEB_HEARTBEAT_MS` as the shared override.
pub fn heartbeat_interval() -> Duration {
    sse::heartbeat_interval()
}

/// Every terminal this server runs.
#[derive(Default)]
pub struct Terminals {
    registry: Registry,
}

impl Terminals {
    pub fn new() -> Self {
        Self::default()
    }

    /// The registry the routes act on.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Close every terminal, for shutdown.
    pub fn close_all(&self) {
        self.registry.close_all();
    }
}

/// The body of `POST /api/terminal`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct CreateBody {
    /// An id chosen by the page, so a reload reattaches to the same shell.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
}

/// `POST /api/terminal`: start a shell in the open project.
pub async fn create(State(state): State<AppState>, body: Bytes) -> Response {
    let body = match api::read_json_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let request: CreateBody = match serde_json::from_value(serde_json::Value::Object(body)) {
        Ok(request) => request,
        Err(err) => {
            return api::error_with_code(
                StatusCode::BAD_REQUEST,
                format!("the terminal request is not valid: {err}"),
                "terminal_rejected",
            );
        }
    };

    if let Some(id) = request.id.as_deref()
        && !is_valid_id(id)
    {
        return api::error_with_code(
            StatusCode::BAD_REQUEST,
            "a terminal id is 32 lowercase hexadecimal characters",
            "terminal_rejected",
        );
    }

    let requested = request.cwd.clone().unwrap_or_default();
    if requested.trim().is_empty() {
        return api::error_with_code(StatusCode::BAD_REQUEST, "cwd is required", "cwd_missing");
    }
    // A shell may only run in a folder the file API may read: the same roots, so
    // "the project the page is showing" is the only place a terminal starts.
    let (roots, default) = super::api::file_roots(&state);
    if roots.is_empty() {
        return api::error_with_code(
            StatusCode::NOT_FOUND,
            "no folder is open for this server yet",
            "cwd_missing",
        );
    }
    let cwd = match super::files::resolve(
        &roots,
        &default,
        &format!("/{}", requested.trim_start_matches('/')),
    ) {
        Ok(resolved) if resolved.path.is_dir() => resolved.path,
        Ok(_) => {
            return api::error_with_code(
                StatusCode::BAD_REQUEST,
                format!("not a directory: {requested}"),
                "cwd_missing",
            );
        }
        Err(refused) => {
            return api::error_with_code(StatusCode::FORBIDDEN, refused.message(), refused.code());
        }
    };

    let cols = clamp(request.cols, 80, terminal::MIN_COLS, terminal::MAX_COLS);
    let rows = clamp(request.rows, 24, terminal::MIN_ROWS, terminal::MAX_ROWS);

    // An id the page already has and this server still runs is the same shell:
    // a reload must reattach, not start a second one beside the first.
    if let Some(id) = request.id.as_deref()
        && let Some(existing) = state.terminals.registry().get(id)
    {
        if existing.cwd == cwd {
            return api::json_response(
                StatusCode::OK,
                json!({ "id": existing.id, "cwd": existing.cwd.display().to_string() }),
            );
        }
        return api::error_with_code(
            StatusCode::CONFLICT,
            "that terminal belongs to a different folder",
            "terminal_conflict",
        );
    }

    let id = request
        .id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let started = tokio::task::spawn_blocking(move || Terminal::spawn(id, &cwd, cols, rows)).await;
    let terminal = match started {
        Ok(Ok(terminal)) => Arc::new(terminal),
        Ok(Err(err)) => return terminal_error(err),
        Err(err) => {
            return api::error_with_code(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("cannot start the terminal: {err}"),
                "terminal_failed",
            );
        }
    };

    let id = terminal.id.clone();
    let cwd = terminal.cwd.display().to_string();
    if !state.terminals.registry().insert(terminal) {
        // Lost a race with another request for the same id; the winner is what
        // the page gets, which is the shell it asked for either way.
        if let Some(existing) = state.terminals.registry().get(&id) {
            return api::json_response(
                StatusCode::OK,
                json!({ "id": existing.id, "cwd": existing.cwd.display().to_string() }),
            );
        }
        return api::error_with_code(
            StatusCode::CONFLICT,
            "that terminal id is already in use",
            "terminal_conflict",
        );
    }
    api::json_response(StatusCode::OK, json!({ "id": id, "cwd": cwd }))
}

/// `GET /api/terminal/:id`: where the shell runs.
pub async fn detail(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match state.terminals.registry().get(&id) {
        Some(terminal) => api::json_response(
            StatusCode::OK,
            json!({ "id": terminal.id, "cwd": terminal.cwd.display().to_string() }),
        ),
        None => not_found(),
    }
}

/// The body of `POST /api/terminal/:id`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct CommandBody {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
}

/// `POST /api/terminal/:id`: type into the shell, or resize it.
pub async fn command(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let body = match api::read_json_body(&body) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let command: CommandBody = match serde_json::from_value(serde_json::Value::Object(body)) {
        Ok(command) => command,
        Err(err) => {
            return api::error_with_code(
                StatusCode::BAD_REQUEST,
                format!("the terminal command is not valid: {err}"),
                "terminal_rejected",
            );
        }
    };
    let Some(terminal) = state.terminals.registry().get(&id) else {
        return not_found();
    };

    match command.kind.as_deref() {
        Some("input") => {
            let Some(data) = command.data else {
                return api::error_with_code(
                    StatusCode::BAD_REQUEST,
                    "input needs `data`",
                    "terminal_rejected",
                );
            };
            if data.len() > terminal::MAX_INPUT_BYTES {
                return api::error_with_code(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("input is limited to {} bytes", terminal::MAX_INPUT_BYTES),
                    "terminal_rejected",
                );
            }
            match terminal.write(&data) {
                Ok(()) => api::json_response(StatusCode::OK, json!({ "success": true })),
                Err(err) => terminal_error(err),
            }
        }
        Some("resize") => {
            let cols = clamp(command.cols, 80, terminal::MIN_COLS, terminal::MAX_COLS);
            let rows = clamp(command.rows, 24, terminal::MIN_ROWS, terminal::MAX_ROWS);
            match terminal.resize(cols, rows) {
                Ok(()) => api::json_response(StatusCode::OK, json!({ "success": true })),
                Err(err) => terminal_error(err),
            }
        }
        Some(other) => api::error_with_code(
            StatusCode::BAD_REQUEST,
            format!("unknown terminal command `{other}`; use `input` or `resize`"),
            "terminal_rejected",
        ),
        None => api::error_with_code(
            StatusCode::BAD_REQUEST,
            "a terminal command type is required, for example \"input\"",
            "terminal_rejected",
        ),
    }
}

/// `DELETE /api/terminal/:id`: close the shell.
pub async fn delete(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    state.terminals.registry().close(&id);
    api::json_response(StatusCode::OK, json!({ "success": true }))
}

/// Query for `GET /api/terminal/:id/events`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct EventsQuery {
    /// The last offset the page drew, so a reconnect resumes instead of repeating.
    #[serde(default)]
    after: Option<u64>,
}

/// `GET /api/terminal/:id/events`: the shell's output.
///
/// The first frame repeats whatever a reconnecting page missed, so a reload
/// repaints the screen instead of an empty one. The stream ends with the
/// terminal, and a stream that ends is what tells a page to stop waiting.
pub async fn events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<EventsQuery>,
    headers: header::HeaderMap,
) -> Response {
    let Some(terminal) = state.terminals.registry().get(&id) else {
        return not_found();
    };

    // `Last-Event-ID` is sent by the browser on a reconnect, so a resumed stream
    // does not depend on the page remembering its offset.
    let after = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .or(query.after);

    let (subscriber, replay) = terminal.subscribe(after);
    let watched = Watched(terminal.clone());
    let stream = futures::stream::unfold(
        StreamState {
            subscriber,
            terminal: terminal.clone(),
            _watched: watched,
            pending: if replay.is_empty() {
                Vec::new()
            } else {
                // The replay is what the page missed; its offset is the terminal's
                // current one, so the next frame continues from there.
                vec![Event::Output {
                    data: replay,
                    offset: terminal.offset(),
                }]
            },
            started: false,
            ended: false,
            heartbeat: tokio::time::interval(heartbeat_interval()),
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
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header(header::CONNECTION, "keep-alive")
        .header("X-Accel-Buffering", "no")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| api::error(StatusCode::INTERNAL_SERVER_ERROR, "cannot open the stream"))
}

/// Per-stream state while a page is connected.
struct StreamState {
    subscriber: tokio::sync::broadcast::Receiver<Event>,
    terminal: Arc<Terminal>,
    /// Marks the terminal unwatched when the stream is dropped.
    _watched: Watched,
    /// Frames ready to write, so one wakeup can carry a batch.
    pending: Vec<Event>,
    started: bool,
    ended: bool,
    heartbeat: tokio::time::Interval,
}

impl StreamState {
    /// The next chunk to write, or `None` when the stream must end.
    async fn next_chunk(&mut self) -> Option<String> {
        let mut out = String::new();
        if !self.started {
            self.started = true;
            // The comment line is what lets a proxy flush the response head
            // before the first byte of output, which may be seconds away.
            out.push_str(&sse::opening_comment());
        }

        for event in std::mem::take(&mut self.pending) {
            write_event(&mut out, &event);
        }
        if self.ended {
            return (!out.is_empty()).then_some(out);
        }

        tokio::select! {
            received = self.subscriber.recv() => match received {
                Ok(event) => {
                    let closes = matches!(event, Event::Exit { .. } | Event::Closed);
                    write_event(&mut out, &event);
                    if closes {
                        self.ended = true;
                    }
                    // Drain what is already queued so a burst of output is
                    // one write, not one per chunk.
                    while let Ok(next) = self.subscriber.try_recv() {
                        let closes = matches!(next, Event::Exit { .. } | Event::Closed);
                        write_event(&mut out, &next);
                        if closes {
                            self.ended = true;
                        }
                    }
                    Some(out)
                }
                Err(RecvError::Lagged(_)) => {
                    // The page fell behind the buffer. The replay window is
                    // what it can still be given; a stale frame would be
                    // worse than a repaint.
                    let replay = self.terminal.replay(None);
                    write_event(&mut out, &Event::Output {
                        data: replay,
                        offset: self.terminal.offset(),
                    });
                    Some(out)
                }
                Err(RecvError::Closed) => {
                    self.ended = true;
                    (!out.is_empty()).then_some(out)
                }
            },
            _ = self.heartbeat.tick() => {
                // A comment line, not a frame: a page parses only `data:`,
                // so a beat never becomes an event it has to ignore.
                out.push_str(&sse::opening_comment());
                Some(out)
            }
        }
    }
}

/// Write one event as a `data:` frame, with its offset as the SSE id.
fn write_event(out: &mut String, event: &Event) {
    if let Some(id) = event.event_id() {
        out.push_str(&format!("id: {id}\n"));
    }
    out.push_str(&sse::frame(&event.to_json()));
}

/// Tells the terminal that this page stopped watching, however the stream ends.
///
/// A dropped response is the only notice a closed tab gives, so the reaper's
/// clock starts here rather than when the shell happens to print something.
struct Watched(Arc<Terminal>);

impl Drop for Watched {
    fn drop(&mut self) {
        self.0.unwatch();
    }
}

fn not_found() -> Response {
    api::error_with_code(
        StatusCode::NOT_FOUND,
        "terminal expired or closed",
        "terminal_expired",
    )
}

fn terminal_error(err: AppError) -> Response {
    api::error_with_code(
        StatusCode::INTERNAL_SERVER_ERROR,
        err.to_string(),
        "terminal_failed",
    )
}

/// Clamp a requested dimension into the range a pty accepts.
fn clamp(value: Option<u16>, fallback: u16, min: u16, max: u16) -> u16 {
    value.unwrap_or(fallback).clamp(min, max)
}

/// Whether an id is the shape a page sends.
fn is_valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_thirty_two_lowercase_hex_characters() {
        assert!(is_valid_id("0123456789abcdef0123456789abcdef"));
        assert!(!is_valid_id("0123456789ABCDEF0123456789abcdef"));
        assert!(!is_valid_id("too-short"));
        assert!(!is_valid_id("0123456789abcdef0123456789abcdeZ"));
    }

    #[test]
    fn dimensions_are_clamped_into_the_range_a_pty_accepts() {
        assert_eq!(clamp(None, 80, 2, 1000), 80);
        assert_eq!(clamp(Some(0), 80, 2, 1000), 2);
        assert_eq!(clamp(Some(5000), 80, 2, 1000), 1000);
        assert_eq!(clamp(Some(120), 80, 2, 1000), 120);
    }

    #[test]
    fn an_event_carries_its_offset_as_the_stream_id() {
        let mut out = String::new();
        write_event(
            &mut out,
            &Event::Output {
                data: "hi".to_string(),
                offset: 7,
            },
        );
        assert!(out.starts_with("id: 7\n"), "{out}");
        assert!(out.contains("\"type\":\"output\""), "{out}");
        assert!(out.ends_with("\n\n"), "{out}");

        // An exit has no offset to resume from, so it carries no id.
        let mut out = String::new();
        write_event(&mut out, &Event::Exit { exit_code: 0 });
        assert!(!out.starts_with("id:"), "{out}");
        assert!(out.contains("\"exitCode\":0"), "{out}");
    }
}
