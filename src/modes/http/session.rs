//! One task per live session, driven over channels.
//!
//! The control layer from [`crate::modes::control`] already speaks commands in
//! and records out; this module gives it a home in a server that has many
//! sessions and many readers per session:
//!
//! ```text
//! HTTP request -> mpsc<Request> -> SessionActor
//!                                  |- events    -> broadcast<Arc<Value>> -> SSE
//!                                  `- responses -> oneshot<Response>     -> HTTP body
//! ```
//!
//! The actor runs on its own thread with a `LocalSet`, because a turn future is
//! not `Send`: the agent loop calls the observer traits, whose implementations
//! hold `RefCell` counters and `&dyn` references. RPC mode drives a turn the same
//! way (`spawn_local`), so this is the established shape for running a picro
//! turn rather than a new constraint. It also keeps one session's long turn from
//! blocking another session's requests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::config::trust::TrustContext;
use crate::error::AppError;
use crate::modes::control::{Command, CommandSource, Control, Input, Output, Response};
use crate::modes::setup::{self, PreparedBase};
use crate::provider::Provider;

/// How many events one reader may fall behind before its stream is closed.
///
/// A reader that lags further has missed structural events it cannot rebuild
/// from later ones, so it is told to reconnect and re-read the session rather
/// than rendering a transcript with a hole in it.
pub const EVENT_BUFFER: usize = 1024;

/// One command on its way to an actor.
struct Request {
    command: Command,
    /// The command's own `id`, used to pair the answer with this request.
    request_id: String,
    reply: oneshot::Sender<Response>,
}

/// Replies waiting for the command that will answer them.
type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Response>>>>;

/// Commands from HTTP requests, with their reply channels.
///
/// The reply channel is registered in [`CommandSource::next`], before the
/// command is handed to the control layer, so it is always in place when the
/// answer is written.
struct Requests {
    rx: mpsc::UnboundedReceiver<Request>,
    pending: Pending,
}

impl CommandSource for Requests {
    async fn next(&mut self) -> Input {
        match self.rx.recv().await {
            Some(request) => {
                self.pending
                    .lock()
                    .expect("pending answers are not poisoned")
                    .insert(request.request_id, request.reply);
                Input::Command(request.command)
            }
            None => Input::End,
        }
    }
}

/// What a session looks like from outside its actor.
#[derive(Clone)]
pub struct SessionHandle {
    pub id: String,
    sender: mpsc::UnboundedSender<Request>,
    events: broadcast::Sender<Arc<Value>>,
    running: Arc<AtomicBool>,
    /// Set once the actor's thread stopped taking commands.
    closed: Arc<AtomicBool>,
}

impl SessionHandle {
    /// Send one command and wait for the control layer's answer.
    ///
    /// The command carries an id of this call's own, so the answer is matched by
    /// id rather than by arrival order: the control layer also writes responses
    /// for commands it could not parse, and those belong to no request.
    pub async fn send(&self, name: &str, body: Map<String, Value>) -> Result<Response, AppError> {
        let request_id = uuid::Uuid::new_v4().to_string();
        let mut body = body;
        body.insert("type".to_string(), Value::String(name.to_string()));
        body.insert("id".to_string(), Value::String(request_id.clone()));
        let text = serde_json::to_string(&body)
            .map_err(|err| AppError::runtime(format!("cannot encode the command: {err}")))?;
        let command = Command::parse(&text)
            .map_err(|err| AppError::runtime(format!("cannot build the command: {err}")))?;

        let (reply, answer) = oneshot::channel();
        self.sender
            .send(Request {
                command,
                request_id,
                reply,
            })
            .map_err(|_| AppError::runtime("the session is no longer running"))?;
        answer
            .await
            .map_err(|_| AppError::runtime("the session stopped before it answered"))
    }

    /// Subscribe to this session's event stream.
    pub fn events(&self) -> broadcast::Receiver<Arc<Value>> {
        self.events.subscribe()
    }

    /// Whether a turn is running right now.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Whether the actor's thread has stopped.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Ask the actor to stop.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

/// Live sessions, by id.
///
/// The registry holds handles only; a session's conversation belongs to its
/// actor, which is why no lock guards the messages.
#[derive(Default)]
pub struct Registry {
    sessions: Mutex<HashMap<String, SessionHandle>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Find a live session, dropping the handle of an actor that stopped.
    pub fn get(&self, id: &str) -> Option<SessionHandle> {
        let mut sessions = self.sessions.lock().expect("registry is not poisoned");
        match sessions.get(id) {
            Some(handle) if !handle.is_closed() => Some(handle.clone()),
            Some(_) => {
                sessions.remove(id);
                None
            }
            None => None,
        }
    }

    /// Ids of sessions with a turn in progress.
    pub fn running(&self) -> Vec<String> {
        let sessions = self.sessions.lock().expect("registry is not poisoned");
        let mut ids = sessions
            .iter()
            .filter(|(_, handle)| !handle.is_closed() && handle.is_running())
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }

    /// Every live session id.
    pub fn ids(&self) -> Vec<String> {
        let mut ids = self
            .sessions
            .lock()
            .expect("registry is not poisoned")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }

    /// Stop every actor, for shutdown.
    pub fn close_all(&self) {
        for handle in self
            .sessions
            .lock()
            .expect("registry is not poisoned")
            .values()
        {
            handle.close();
        }
    }

    fn insert(&self, handle: SessionHandle) {
        self.sessions
            .lock()
            .expect("registry is not poisoned")
            .insert(handle.id.clone(), handle);
    }
}

/// How a session should be prepared.
pub struct Open<'a> {
    pub cli: &'a Cli,
    pub provider: Arc<dyn Provider>,
    /// Session file of an existing session, or `None` to create a new one.
    pub file: Option<PathBuf>,
    /// Working directory, when it differs from the server's.
    pub cwd: Option<PathBuf>,
}

/// Start a session actor and register it.
///
/// Building the [`PreparedBase`] touches the filesystem — settings, skills, the
/// session file and its lock — so it runs on the actor's own thread instead of
/// blocking the server's runtime.
pub async fn start(registry: &Registry, open: Open<'_>) -> Result<SessionHandle, AppError> {
    let (commands, rx) = mpsc::unbounded_channel();
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let (events, _) = broadcast::channel(EVENT_BUFFER);
    let (ready, started) = oneshot::channel();
    let running = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));

    let cli = open.cli.clone();
    let provider = open.provider;
    let file = open.file;
    let cwd = open.cwd;
    let actor_events = events.clone();
    let actor_running = running.clone();
    let actor_closed = closed.clone();
    let actor_pending = pending.clone();

    let spawned = std::thread::Builder::new()
        .name("picro-session".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    let _ = ready.send(Err(AppError::runtime(format!(
                        "cannot start the session runtime: {err}"
                    ))));
                    return;
                }
            };
            let local = tokio::task::LocalSet::new();
            runtime.block_on(local.run_until(async move {
                let base = match prepare(&cli, file.as_deref(), cwd.as_deref()) {
                    Ok(base) => base,
                    Err(err) => {
                        let _ = ready.send(Err(err));
                        return;
                    }
                };
                let id = base.session.id().to_string();
                let out = SessionOutput {
                    events: actor_events,
                    running: actor_running,
                    session_id: id.clone(),
                    seq: Mutex::new(0),
                    pending: actor_pending.clone(),
                };
                let _ = ready.send(Ok(id));

                let mut source = Requests {
                    rx,
                    pending: actor_pending,
                };
                let mut control = Control::new(base, &*provider, &out, None);
                let _ = control.serve(&mut source).await;
                actor_closed.store(true, Ordering::Relaxed);
            }));
        });

    if let Err(err) = spawned {
        return Err(AppError::runtime(format!(
            "cannot start the session thread: {err}"
        )));
    }

    let id = match started.await {
        Ok(Ok(id)) => id,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(AppError::runtime(
                "the session thread stopped before it opened",
            ));
        }
    };

    let handle = SessionHandle {
        id,
        sender: commands,
        events,
        running,
        closed,
    };
    registry.insert(handle.clone());
    Ok(handle)
}

/// Build the session state for one actor.
fn prepare(cli: &Cli, file: Option<&Path>, cwd: Option<&Path>) -> Result<PreparedBase, AppError> {
    let mut diagnostics = Diagnostics::new();
    let mut scoped = cli.clone();
    if let Some(file) = file {
        scoped.session = Some(file.display().to_string());
        scoped.continue_session = false;
        scoped.session_id = None;
    }
    match cwd {
        Some(cwd) => setup::prepare_base_at(
            &scoped,
            cwd,
            TrustContext::NON_INTERACTIVE,
            &mut diagnostics,
        ),
        None => setup::prepare_base(&scoped, TrustContext::NON_INTERACTIVE, &mut diagnostics),
    }
}

/// The event and answer side of one session.
///
/// Events are stamped with the session id and a monotonic `seq`, so a page that
/// reconnects can tell what it already applied. Responses never reach the event
/// stream: HTTP delivers them as the body of the request that asked.
struct SessionOutput {
    events: broadcast::Sender<Arc<Value>>,
    running: Arc<AtomicBool>,
    session_id: String,
    seq: Mutex<u64>,
    pending: Pending,
}

impl Output for SessionOutput {
    fn event(&self, value: &Value) -> Result<(), AppError> {
        // A turn opens with `agent_start` and settles with `agent_settled`;
        // everything between them is the running window that
        // `/api/agent/running` reports.
        match value.get("type").and_then(Value::as_str) {
            Some("agent_start") => self.running.store(true, Ordering::Relaxed),
            Some("agent_settled") => self.running.store(false, Ordering::Relaxed),
            _ => {}
        }

        let seq = {
            let mut seq = self.seq.lock().expect("sequence is not poisoned");
            *seq += 1;
            *seq
        };
        // A send failure only means every reader disconnected; the turn must
        // keep running so a later reader can still read the session.
        let _ = self.events.send(Arc::new(super::sse::stamp(
            value.clone(),
            &self.session_id,
            seq,
        )));
        Ok(())
    }

    fn respond(&self, response: &Response) -> Result<(), AppError> {
        let Some(id) = response.id.as_ref().and_then(Value::as_str) else {
            // A record the control layer could not parse has no request behind
            // it, so nothing is waiting for this answer.
            return Ok(());
        };
        let sender = self
            .pending
            .lock()
            .expect("pending answers are not poisoned")
            .remove(id);
        if let Some(sender) = sender {
            let _ = sender.send(response.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn handle(id: &str, running: bool) -> SessionHandle {
        let (commands, rx) = mpsc::unbounded_channel();
        std::mem::forget(rx);
        let (events, _) = broadcast::channel(4);
        SessionHandle {
            id: id.to_string(),
            sender: commands,
            events,
            running: Arc::new(AtomicBool::new(running)),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn output() -> SessionOutput {
        let (events, _) = broadcast::channel(16);
        SessionOutput {
            events,
            running: Arc::new(AtomicBool::new(false)),
            session_id: "s1".to_string(),
            seq: Mutex::new(0),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    #[test]
    fn a_registry_forgets_actors_that_stopped() {
        let registry = Registry::new();
        let handle = handle("s1", false);
        registry.insert(handle.clone());
        assert!(registry.get("s1").is_some());

        handle.close();
        assert!(registry.get("s1").is_none());
        assert!(registry.ids().is_empty());
    }

    #[test]
    fn running_lists_only_sessions_with_a_turn_in_progress() {
        let registry = Registry::new();
        for (id, running) in [("a", true), ("b", false), ("c", true)] {
            registry.insert(handle(id, running));
        }
        assert_eq!(registry.running(), vec!["a".to_string(), "c".to_string()]);
    }

    #[test]
    fn agent_start_and_settled_track_the_running_window() {
        let out = output();
        assert!(!out.running.load(Ordering::Relaxed));

        out.event(&json!({ "type": "agent_start" })).unwrap();
        assert!(out.running.load(Ordering::Relaxed));

        out.event(&json!({ "type": "message_start" })).unwrap();
        assert!(
            out.running.load(Ordering::Relaxed),
            "a message keeps the turn running"
        );

        out.event(&json!({ "type": "agent_settled" })).unwrap();
        assert!(!out.running.load(Ordering::Relaxed));
    }

    #[test]
    fn events_are_stamped_in_order_and_carry_the_session_id() {
        let out = output();
        let mut reader = out.events.subscribe();
        out.event(&json!({ "type": "agent_start" })).unwrap();
        out.event(&json!({ "type": "agent_end" })).unwrap();

        let first = reader.try_recv().unwrap();
        let second = reader.try_recv().unwrap();
        assert_eq!(first["seq"], json!(1));
        assert_eq!(second["seq"], json!(2));
        assert_eq!(first["sessionId"], json!("s1"));
    }

    #[test]
    fn a_response_resolves_the_request_with_its_id() {
        let out = output();
        let (reply, mut answer) = oneshot::channel();
        out.pending
            .lock()
            .unwrap()
            .insert("req-1".to_string(), reply);

        out.respond(&Response::success(
            Some(json!("req-1")),
            "get_state",
            Value::Null,
        ))
        .unwrap();

        assert_eq!(answer.try_recv().unwrap().command, "get_state");
        assert!(out.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn a_response_for_another_request_does_not_steal_a_waiting_one() {
        let out = output();
        let (reply, mut answer) = oneshot::channel();
        out.pending
            .lock()
            .unwrap()
            .insert("mine".to_string(), reply);

        out.respond(&Response::success(
            Some(json!("someone-else")),
            "get_state",
            Value::Null,
        ))
        .unwrap();
        assert!(answer.try_recv().is_err(), "no answer yet");

        out.respond(&Response::success(
            Some(json!("mine")),
            "get_state",
            Value::Null,
        ))
        .unwrap();
        assert_eq!(answer.try_recv().unwrap().command, "get_state");
    }

    #[test]
    fn a_parse_error_response_has_no_request_and_is_dropped() {
        let out = output();
        out.respond(&Response::failure(None, "parse", "bad json"))
            .unwrap();
    }

    #[test]
    fn responses_never_reach_the_event_stream() {
        let out = output();
        let mut reader = out.events.subscribe();
        out.respond(&Response::success(
            Some(json!("req-1")),
            "get_state",
            Value::Null,
        ))
        .unwrap();
        assert!(reader.try_recv().is_err());
    }
}
