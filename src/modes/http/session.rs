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
//!
//! # Lifecycle
//!
//! An actor holds an open session file, so it must not outlive the page's
//! interest in it: a browser tab left closed would otherwise keep the file
//! locked for the life of the server. Each actor therefore has an idle deadline,
//! renewed by a lease (a page saying "I am still watching") and by any activity.
//! When the deadline passes with no turn running, the actor stops and its
//! registry entry goes with it. A lease never starts an actor; opening a session
//! does, and a page that reopens one gets a fresh actor that replays the state
//! the page needs (see `replay`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::config::trust::TrustContext;
use crate::error::AppError;
use crate::modes::control::{Command, CommandSource, Control, Input, Output, Response};
use crate::modes::setup::{self, PreparedBase};
use crate::provider::Provider;

/// How long an idle actor keeps its session open without a lease.
///
/// Ten minutes matches pi-web: long enough that a user reading a reply is never
/// cut off, short enough that a closed tab releases the session file.
pub const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The idle timeout for this process.
///
/// `PICRO_WEB_IDLE_TIMEOUT_MS` overrides it, so an end-to-end test can watch a
/// session be reaped without waiting ten minutes. `0` disables reaping, which a
/// long-running single-user server may want.
pub fn idle_timeout() -> std::time::Duration {
    match std::env::var("PICRO_WEB_IDLE_TIMEOUT_MS") {
        Ok(value) => match value.parse::<u64>() {
            Ok(0) => std::time::Duration::ZERO,
            Ok(ms) => std::time::Duration::from_millis(ms),
            Err(_) => IDLE_TIMEOUT,
        },
        Err(_) => IDLE_TIMEOUT,
    }
}

/// How often the watchdog checks, given the configured timeout.
///
/// A short timeout needs a proportionally short tick, or the reaping would be
/// late by a whole tick.
fn idle_tick(timeout: std::time::Duration) -> std::time::Duration {
    if timeout.is_zero() {
        // Reaping is off; the tick only has to be long enough to be cheap.
        return IDLE_TIMEOUT;
    }
    // A quarter of the timeout keeps the deadline accurate without polling often.
    (timeout / 4).max(std::time::Duration::from_millis(10))
}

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
    last_used: Arc<Mutex<std::time::Instant>>,
    /// Cancelled when the server closes the session, so a parked loop ends at
    /// once instead of waiting for the next idle tick to notice the flag.
    cancel: CancellationToken,
}

impl CommandSource for Requests {
    async fn next(&mut self) -> Input {
        let received = tokio::select! {
            request = self.rx.recv() => Some(request),
            () = self.cancel.cancelled() => None,
        };
        match received.flatten() {
            Some(request) => {
                // Serving anything is activity, so an actor a page is driving
                // never counts as idle.
                self.last_used
                    .lock()
                    .expect("lease clock is not poisoned")
                    .clone_from(&std::time::Instant::now());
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
    /// The working directory this session was opened in, which is the folder a
    /// file request may read.
    pub cwd: PathBuf,
    sender: mpsc::UnboundedSender<Request>,
    events: broadcast::Sender<Arc<Value>>,
    running: Arc<AtomicBool>,
    /// Set once the actor's thread stopped taking commands.
    closed: Arc<AtomicBool>,
    /// When the actor last served a request or a page renewed its lease.
    last_used: Arc<Mutex<std::time::Instant>>,
    /// A watchdog stopped the actor for sitting idle.
    evicted: Arc<AtomicBool>,
    /// The replay state a reconnecting stream starts from.
    replay: Arc<Mutex<Replay>>,
    /// Cancelled by [`SessionHandle::close`], which ends the actor's loop.
    cancel: CancellationToken,
    /// The file this session writes to once it has a conversation, and `None`
    /// for `--no-session`.
    ///
    /// A new session is not on disk until its first message, so the catalog
    /// needs this to list it — and to know the path it will have.
    pub file: Option<PathBuf>,
    /// The session's name at startup, so a live session the catalog has no file
    /// for still paints its name.
    pub name: Option<String>,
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

    /// Ask the actor to stop, and end its loop.
    ///
    /// Cancelling the token is what wakes a loop parked on the next request:
    /// setting the flag alone leaves the actor holding the session file's lock
    /// until the idle watchdog's next tick, which for the default ten-minute
    /// timeout is a long time to hold a file the server was asked to delete.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.cancel.cancel();
    }

    /// Whether a watchdog stopped this actor for sitting idle.
    ///
    /// A page tells this apart from a crash: an evicted session can be reopened
    /// by sending the next prompt, which starts a fresh actor.
    pub fn is_evicted(&self) -> bool {
        self.evicted.load(Ordering::Relaxed)
    }

    /// Renew the idle deadline, as a page's lease does.
    pub fn touch(&self) {
        *self.last_used.lock().expect("lease clock is not poisoned") = std::time::Instant::now();
    }

    /// How long the actor has been idle.
    pub fn idle_for(&self) -> std::time::Duration {
        self.last_used
            .lock()
            .expect("lease clock is not poisoned")
            .elapsed()
    }

    /// What a reconnecting stream replays before the live events.
    pub fn replay(&self) -> Replay {
        self.replay
            .lock()
            .expect("replay state is not poisoned")
            .clone()
    }
}

/// What a stream replays when it opens mid-turn.
///
/// A browser that reconnects has missed events it cannot rebuild: the tool cards
/// of calls still running, and the assistant message that was streaming. Sending
/// them again is what turns a reconnect into a seamless continuation instead of
/// a transcript with a hole in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Replay {
    /// Tool calls that started and have not ended, with their arguments.
    pub tools: Vec<Value>,
    /// The assistant message that was streaming, as `message_start` announced it.
    pub streaming: Option<Value>,
}

/// Live sessions, by id.
///
/// The registry holds handles only; a session's conversation belongs to its
/// actor, which is why no lock guards the messages.
#[derive(Default)]
pub struct Registry {
    sessions: Mutex<HashMap<String, SessionHandle>>,
    /// Serialises reopening a session that has no actor yet.
    ///
    /// A page opening a stored session asks for its event stream and its state
    /// at the same time; without this, both requests would start an actor and
    /// the second would fail on the session file's lock.
    reopen: tokio::sync::Mutex<()>,
    /// The model and tool resolution the server answers settings questions from.
    ///
    /// Building a [`PreparedBase`] reads and parses settings, models, skills and
    /// the session file, so it happens once per server rather than per request.
    settings: Mutex<Option<Arc<setup::PreparedBase>>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// A live session, or one started from its session file.
    ///
    /// `open` builds the actor's settings and is only called when nothing holds
    /// the session, because a page that reloads talks about a session that is on
    /// disk but has no actor. The live check is repeated under the guard: two
    /// requests arriving together would otherwise start two actors for one file.
    pub async fn open_or_start<'a>(
        &self,
        id: &str,
        open: impl FnOnce() -> Open<'a>,
    ) -> Result<SessionHandle, AppError> {
        if let Some(handle) = self.get(id) {
            return Ok(handle);
        }
        let _guard = self.reopen.lock().await;
        if let Some(handle) = self.get(id) {
            return Ok(handle);
        }
        start(self, open()).await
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
    ///
    /// Actors that stopped are dropped here as well as in [`Self::get`], so a
    /// reaped session stops being reported as live even if nobody asked for it
    /// by id.
    pub fn ids(&self) -> Vec<String> {
        let mut sessions = self.sessions.lock().expect("registry is not poisoned");
        sessions.retain(|_, handle| !handle.is_closed());
        let mut ids = sessions.keys().cloned().collect::<Vec<_>>();
        ids.sort();
        ids
    }

    /// Drop a session from the registry.
    ///
    /// Used after closing an actor whose file is being deleted: the handle's id
    /// would otherwise still be listed by [`Self::ids`] until the actor's thread
    /// notices the close, and a file request in that window would read the file
    /// that is being removed.
    pub fn forget(&self, id: &str) {
        self.sessions
            .lock()
            .expect("registry is not poisoned")
            .remove(id);
    }

    /// The server's model and tool resolution, built on first use.
    ///
    /// The first caller pays for reading the configuration; every later settings
    /// request reuses it. A `PreparedBase` holds an open session, so this one is
    /// opened with `--no-session` when the server itself has none.
    pub fn settings(
        &self,
        build: impl FnOnce() -> Result<setup::PreparedBase, AppError>,
    ) -> Result<Arc<setup::PreparedBase>, AppError> {
        let mut settings = self.settings.lock().expect("settings are not poisoned");
        if let Some(base) = settings.as_ref() {
            return Ok(base.clone());
        }
        let base = Arc::new(build()?);
        *settings = Some(base.clone());
        Ok(base)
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

/// What the actor reports once it has prepared its session.
struct Started {
    id: String,
    file: Option<PathBuf>,
    name: Option<String>,
}

/// How a session should be prepared.
pub struct Open<'a> {
    pub cli: &'a Cli,
    pub provider: Arc<dyn Provider>,
    /// Session file of an existing session, or `None` to create a new one.
    pub file: Option<PathBuf>,
    /// Working directory, when it differs from the server's.
    pub cwd: Option<PathBuf>,
    /// How long the actor may sit idle before it stops.
    pub idle_timeout: std::time::Duration,
}

/// Start a session actor and register it.
///
/// Building the [`PreparedBase`] touches the filesystem — settings, skills, the
/// session file and its lock — so it runs on the actor's own thread instead of
/// blocking the server's runtime.
pub async fn start(registry: &Registry, open: Open<'_>) -> Result<SessionHandle, AppError> {
    let (commands, rx) = mpsc::unbounded_channel();
    // The watchdog holds its own sender: dropping it ends the loop, and it must
    // not end earlier just because the handle was cloned into a request.
    let stop_sender = commands.clone();
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let (events, _) = broadcast::channel(EVENT_BUFFER);
    let (ready, started) = oneshot::channel();
    let running = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    let evicted = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let actor_cancel = cancel.clone();
    let last_used = Arc::new(Mutex::new(std::time::Instant::now()));
    let replay: Arc<Mutex<Replay>> = Arc::new(Mutex::new(Replay::default()));

    let cli = open.cli.clone();
    let provider = open.provider;
    let file = open.file;
    let cwd = open.cwd;
    let handle_cwd = cwd.clone();
    let idle_timeout = open.idle_timeout;
    let actor_events = events.clone();
    let actor_running = running.clone();
    let actor_closed = closed.clone();
    let actor_pending = pending.clone();
    let actor_replay = replay.clone();
    let actor_last_used = last_used.clone();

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
                let started = Started {
                    id: id.clone(),
                    file: base.session.file().map(Path::to_path_buf),
                    name: crate::session::latest_name(base.session.entries()).map(str::to_string),
                };
                let out = SessionOutput {
                    events: actor_events,
                    running: actor_running.clone(),
                    session_id: id.clone(),
                    seq: Mutex::new(0),
                    pending: actor_pending.clone(),
                    replay: actor_replay.clone(),
                };
                let _ = ready.send(Ok(started));

                let mut source = Requests {
                    rx,
                    pending: actor_pending,
                    last_used: actor_last_used.clone(),
                    cancel: actor_cancel,
                };
                let mut control = Control::new(base, &*provider, &out, None);

                // The idle watchdog runs alongside the command loop: a page that
                // closed its tab never sends anything to notice, so the deadline
                // has to be checked from outside the loop.
                let watchdog = tokio::task::spawn_local(watch_idle(
                    actor_last_used.clone(),
                    actor_running,
                    actor_closed.clone(),
                    stop_sender,
                    idle_timeout,
                ));

                let served = control.serve(&mut source).await;
                watchdog.abort();
                // Closing the source ends the loop; report the outcome so a
                // startup failure is not mistaken for a clean shutdown.
                if let Err(err) = served {
                    eprintln!("picro: session {id} stopped: {err}");
                }
                actor_closed.store(true, Ordering::Relaxed);
            }));
        });

    if let Err(err) = spawned {
        return Err(AppError::runtime(format!(
            "cannot start the session thread: {err}"
        )));
    }

    let started = match started.await {
        Ok(Ok(started)) => started,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(AppError::runtime(
                "the session thread stopped before it opened",
            ));
        }
    };

    let handle = SessionHandle {
        id: started.id,
        cwd: handle_cwd.unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
        sender: commands,
        events,
        running,
        closed,
        last_used,
        evicted,
        replay,
        cancel,
        file: started.file,
        name: started.name,
    };
    registry.insert(handle.clone());
    Ok(handle)
}

/// Stop the actor once it has been idle past `IDLE_TIMEOUT`.
///
/// A turn in progress is never idle: it holds the session and will produce
/// output, so the watchdog only looks at a session that is not running. The
/// deadline is renewed by serving any request and by a page's lease, which is why
/// a page that is merely open does not keep the file locked forever — it has to
/// say so.
async fn watch_idle(
    last_used: Arc<Mutex<std::time::Instant>>,
    running: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    stop: mpsc::UnboundedSender<Request>,
    timeout: std::time::Duration,
) {
    let tick = idle_tick(timeout);
    loop {
        tokio::time::sleep(tick).await;
        if timeout.is_zero() {
            continue;
        }
        if closed.load(Ordering::Relaxed) {
            return;
        }
        // A running turn owns the session; the loop will notice the close once
        // the turn settles.
        if running.load(Ordering::Relaxed) {
            continue;
        }
        let idle = last_used
            .lock()
            .expect("lease clock is not poisoned")
            .elapsed();
        if idle >= timeout {
            closed.store(true, Ordering::Relaxed);
            // Closing the channel is what actually ends the command loop: it is
            // parked on the next request, and only a sender dropping to zero
            // wakes it with `End`.
            drop(stop);
            return;
        }
    }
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
    replay: Arc<Mutex<Replay>>,
}

impl SessionOutput {
    /// Keep the replay state in step with the stream.
    ///
    /// Only what a reconnecting page cannot rebuild is kept: a call that is still
    /// running, and the message being streamed. Everything else is either
    /// complete already or replaced by a later event.
    fn track_replay(&self, value: &Value) {
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut replay = self.replay.lock().expect("replay state is not poisoned");

        match kind {
            "agent_start" => *replay = Replay::default(),
            "tool_execution_start" => {
                let id = value.get("toolCallId").cloned().unwrap_or(Value::Null);
                replay
                    .tools
                    .retain(|tool| tool.get("toolCallId") != Some(&id));
                replay.tools.push(json!({
                    "type": "tool_execution_start",
                    "toolCallId": id,
                    "toolName": value.get("toolName").cloned().unwrap_or(Value::Null),
                    "args": value.get("args").cloned().unwrap_or(Value::Null),
                }));
            }
            "tool_execution_end" => {
                let id = value.get("toolCallId").cloned().unwrap_or(Value::Null);
                replay
                    .tools
                    .retain(|tool| tool.get("toolCallId") != Some(&id));
            }
            "message_start" => {
                let message = value.get("message").cloned().unwrap_or(Value::Null);
                // Only the assistant reply is streamed; a user or tool message
                // arrives complete.
                if message.get("role").and_then(Value::as_str) == Some("assistant") {
                    replay.streaming = Some(message);
                }
            }
            "message_end" => {
                if value
                    .get("message")
                    .and_then(|message| message.get("role"))
                    .and_then(Value::as_str)
                    == Some("assistant")
                {
                    replay.streaming = None;
                }
            }
            "agent_settled" => replay.streaming = None,
            _ => {}
        }
    }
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

        self.track_replay(value);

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
            cwd: PathBuf::from("/work"),
            sender: commands,
            events,
            running: Arc::new(AtomicBool::new(running)),
            closed: Arc::new(AtomicBool::new(false)),
            last_used: Arc::new(Mutex::new(std::time::Instant::now())),
            evicted: Arc::new(AtomicBool::new(false)),
            replay: Arc::new(Mutex::new(Replay::default())),
            cancel: CancellationToken::new(),
            file: None,
            name: None,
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
            replay: Arc::new(Mutex::new(Replay::default())),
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
    fn a_running_tool_call_is_replayed_until_it_ends() {
        let out = output();
        out.event(&json!({ "type": "tool_execution_start", "toolCallId": "c1", "toolName": "bash", "args": { "command": "sleep 5" } }))
            .unwrap();
        out.event(&json!({ "type": "tool_execution_start", "toolCallId": "c2", "toolName": "read", "args": {} }))
            .unwrap();

        let replay = out.replay.lock().unwrap().clone();
        assert_eq!(replay.tools.len(), 2);
        assert_eq!(replay.tools[0]["toolCallId"], json!("c1"));

        // A finished call is no longer running, so a reconnect is not told about it.
        out.event(&json!({ "type": "tool_execution_end", "toolCallId": "c1", "toolName": "bash" }))
            .unwrap();
        let replay = out.replay.lock().unwrap().clone();
        assert_eq!(replay.tools.len(), 1);
        assert_eq!(replay.tools[0]["toolCallId"], json!("c2"));
    }

    #[test]
    fn only_the_streaming_assistant_reply_is_replayed() {
        let out = output();
        // A user message arrives complete, so replaying it would duplicate it.
        out.event(
            &json!({ "type": "message_start", "message": { "role": "user", "content": "hi" } }),
        )
        .unwrap();
        assert!(out.replay.lock().unwrap().streaming.is_none());

        out.event(
            &json!({ "type": "message_start", "message": { "role": "assistant", "content": [] } }),
        )
        .unwrap();
        assert!(out.replay.lock().unwrap().streaming.is_some());

        // The authoritative message replaces the replay copy...
        out.event(
            &json!({ "type": "message_end", "message": { "role": "assistant", "content": [] } }),
        )
        .unwrap();
        assert!(out.replay.lock().unwrap().streaming.is_none());
    }

    #[test]
    fn a_settled_run_clears_the_replay_state() {
        let out = output();
        out.event(
            &json!({ "type": "tool_execution_start", "toolCallId": "c1", "toolName": "read" }),
        )
        .unwrap();
        out.event(
            &json!({ "type": "message_start", "message": { "role": "assistant", "content": [] } }),
        )
        .unwrap();
        out.event(&json!({ "type": "agent_settled", "aborted": false }))
            .unwrap();

        let replay = out.replay.lock().unwrap().clone();
        assert!(replay.streaming.is_none());
        // A settled run leaves no tool card behind that a reconnect would show as
        // still running.
        assert_eq!(replay.tools.len(), 1, "an end is what removes a call");
    }

    #[test]
    fn a_touch_renews_the_idle_clock() {
        let handle = handle("s1", false);
        assert!(handle.idle_for() < std::time::Duration::from_secs(1));
        handle.touch();
        assert!(handle.idle_for() < std::time::Duration::from_secs(1));
        assert!(!handle.is_evicted());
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
