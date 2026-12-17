//! A shell on a pseudo-terminal, per page.
//!
//! The Web UI's terminal is a real shell, not a command runner: a program that
//! draws a full-screen interface, reads arrow keys, or asks the terminal for its
//! size needs a pty, and a pipe would break all three. A terminal is therefore an
//! `openpty` pair, a child in its own session, and a task that publishes what the
//! child writes.
//!
//! What this module owns:
//!
//! - one child per terminal, in its own session, ended when the terminal is
//!   closed, when its page leaves, and when the server stops;
//! - a bounded replay buffer, so a page that reconnects repaints the last screen
//!   instead of an empty one;
//! - a subscriber list, so several streams can read one terminal.
//!
//! What it deliberately does not own: the HTTP routes (see [`super::api`]) and
//! the page's rendering (xterm.js in `web/`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::error::AppError;

/// How many bytes of output a reconnecting page is given back.
///
/// A screen of a 200-column terminal is a few kilobytes; a build's output is
/// megabytes. The window is what a page can repaint from, not a log.
pub const MAX_BACKLOG: usize = 128 * 1024;

/// How many output chunks one reader may fall behind before it is disconnected.
pub const OUTPUT_BUFFER: usize = 512;

/// How long a terminal no page is watching is kept before its shell is closed.
///
/// A page that reloads reconnects within a second; a tab closed for good should
/// not leave a shell behind. A shell busy in the foreground (a dev server, a
/// build) is kept, because closing it would kill the work rather than the reader.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(120);

/// Environment variables a shell must not inherit from the server.
///
/// They describe *this* picro run — its session, model, and provider — and a
/// shell that read them would think it is inside the agent's own turn. The list
/// mirrors what `src/shell.rs` removes from `!` commands.
const SCRUBBED: &[&str] = &[
    "AI_AGENT",
    "PI_CODING_AGENT",
    "PI_PROVIDER",
    "PI_MODEL",
    "PI_REASONING_LEVEL",
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
];

/// The largest input one request may carry, in bytes.
///
/// A paste is the biggest legitimate write; a megabyte of keystrokes is far above
/// any of them and far below what a stray upload would cost.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// The window sizes a page may ask for.
pub const MIN_COLS: u16 = 2;
pub const MAX_COLS: u16 = 1000;
pub const MIN_ROWS: u16 = 2;
pub const MAX_ROWS: u16 = 1000;

/// The variables whose names look like a credential.
///
/// A provider's key is read from `<PROVIDER>_API_KEY`, so the suffix identifies
/// one; a name-based rule catches every provider without listing them.
fn is_credential(name: &str) -> bool {
    name.ends_with("_API_KEY") || name.ends_with("_API_KEY_FILE") || name == "PI_WEB_PASSWORD"
}

/// One output event, as a page reads it.
#[derive(Debug, Clone)]
pub enum Event {
    /// Bytes the shell wrote, and the stream offset after them.
    Output { data: String, offset: u64 },
    /// The shell exited on its own.
    Exit { exit_code: i32 },
    /// The terminal was closed, so the stream must end.
    Closed,
}

impl Event {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Output { data, offset } => {
                json!({ "type": "output", "data": data, "offset": offset })
            }
            Self::Exit { exit_code } => json!({ "type": "exit", "exitCode": exit_code }),
            Self::Closed => json!({ "type": "closed" }),
        }
    }

    /// The SSE `id:` a page sends back as `after` when it reconnects.
    pub fn event_id(&self) -> Option<u64> {
        match self {
            Self::Output { offset, .. } => Some(*offset),
            _ => None,
        }
    }
}

/// The state a reader task and the terminal share.
///
/// It is a handle rather than the terminal itself so the reading task can hold it
/// without keeping the registry's entry alive.
struct Shared {
    backlog: Mutex<String>,
    offset: AtomicU64,
    subscribers: Mutex<Vec<broadcast::Sender<Event>>>,
    closed: AtomicBool,
    exit_code: Mutex<Option<i32>>,
    /// When the last page stopped watching, or `None` while one is.
    ///
    /// A terminal starts detached: a page that creates one and never opens its
    /// stream must not leave a shell behind. Opening the stream clears this.
    detached: Mutex<Option<Instant>>,
}

impl Shared {
    fn new() -> Self {
        Self {
            backlog: Mutex::new(String::new()),
            offset: AtomicU64::new(0),
            subscribers: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
            exit_code: Mutex::new(None),
            detached: Mutex::new(Some(Instant::now())),
        }
    }

    /// Append one chunk to the replay window and publish it.
    fn publish(&self, data: String) {
        let offset = {
            let Ok(mut window) = self.backlog.lock() else {
                return;
            };
            window.push_str(&data);
            if window.len() > MAX_BACKLOG {
                // Trim on a character boundary: a sliced UTF-8 sequence would be
                // invalid in the page that replays the window.
                let mut cut = window.len() - MAX_BACKLOG;
                while cut < window.len() && !window.is_char_boundary(cut) {
                    cut += 1;
                }
                window.drain(..cut);
            }
            self.offset.fetch_add(data.len() as u64, Ordering::Relaxed) + data.len() as u64
        };
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(list) = self.subscribers.lock() {
            for sender in list.iter() {
                let _ = sender.send(Event::Output {
                    data: data.clone(),
                    offset,
                });
            }
        }
    }

    fn broadcast(&self, event: Event) {
        if let Ok(list) = self.subscribers.lock() {
            for sender in list.iter() {
                let _ = sender.send(event.clone());
            }
        }
    }

    /// The bytes a page needs to repaint, from `after` when they are still held.
    fn replay(&self, after: Option<u64>) -> String {
        let Ok(window) = self.backlog.lock() else {
            return String::new();
        };
        let offset = self.offset.load(Ordering::Relaxed);
        let start = offset.saturating_sub(window.len() as u64);
        match after {
            Some(after) if after >= start && after <= offset => {
                let skip = (after - start) as usize;
                window.get(skip..).unwrap_or_default().to_string()
            }
            // No cursor, or one older than the window: the whole screen is what
            // the page can still draw, so that is what it gets.
            _ => window.clone(),
        }
    }
}

/// A live terminal.
pub struct Terminal {
    pub id: String,
    /// The folder the shell was started in, which is what a page titles it with.
    pub cwd: PathBuf,
    /// Writes to the shell, and the descriptor `resize` acts on.
    master: Mutex<Option<OwnedFd>>,
    /// The shell's pid, which leads its process group.
    pid: i32,
    shared: Arc<Shared>,
}

impl Terminal {
    /// Start a shell in `cwd`, sized `cols` by `rows`.
    pub fn spawn(
        id: impl Into<String>,
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<Self, AppError> {
        let id = id.into();
        let (master, slave) = open_pty(cols, rows)?;
        let (shell, args) = shell_command();

        let (stdin_fd, stdout_fd) = match (slave.try_clone(), slave.try_clone()) {
            (Ok(stdin), Ok(stdout)) => (stdin, stdout),
            (Err(err), _) | (_, Err(err)) => {
                return Err(AppError::runtime(format!(
                    "cannot prepare the terminal: {err}"
                )));
            }
        };

        let mut command = Command::new(&shell);
        command.args(&args);
        command.current_dir(cwd);
        // All three streams are the pty, so the shell sees a terminal on each;
        // a program that checks `isatty` must see the truth.
        command
            .stdin(Stdio::from(stdin_fd))
            .stdout(Stdio::from(stdout_fd))
            .stderr(Stdio::from(slave));
        command
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor");
        for name in SCRUBBED {
            command.env_remove(name);
        }
        for name in std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
        {
            if is_credential(&name) {
                command.env_remove(&name);
            }
        }

        // The child must lead its own session and take the pty as its controlling
        // terminal. `forkpty` in the parent would be a fork in a multi-threaded
        // server, so the same setup is done between `fork` and `exec`.
        let master_fd = master.as_raw_fd();
        // SAFETY: `setsid` and `ioctl(TIOCSCTTY)` are async-signal-safe, which is
        // the contract of `pre_exec`.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(master_fd, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = command
            .spawn()
            .map_err(|err| AppError::runtime(format!("cannot start {}: {err}", shell.display())))?;
        let pid = child.id() as i32;

        let shared = Arc::new(Shared::new());
        let terminal = Self {
            id,
            cwd: cwd.to_path_buf(),
            master: Mutex::new(Some(master)),
            pid,
            shared: shared.clone(),
        };
        terminal.start_reading(child);
        Ok(terminal)
    }

    /// Read the pty until it ends, publishing each chunk.
    ///
    /// A blocking read runs on the shared blocking pool rather than a thread of
    /// its own: a page may open several terminals, and idle ones must not each
    /// hold a scheduler thread. The reader also owns the child, so it can reap it
    /// when the pty ends.
    fn start_reading(&self, mut child: Child) {
        let Ok(fd) = self
            .master
            .lock()
            .expect("the terminal is not poisoned")
            .as_ref()
            .map(|master| master.try_clone())
            .unwrap_or_else(|| Err(std::io::Error::other("the terminal has no pty")))
        else {
            return;
        };
        let shared = self.shared.clone();

        tokio::task::spawn_blocking(move || {
            let mut file = std::fs::File::from(fd);
            let mut buffer = [0u8; 8192];
            loop {
                match file.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        // Bytes are forwarded as read: a multi-byte character split
                        // across two reads is reassembled by xterm, and re-encoding
                        // here would turn invalid bytes into replacement ones.
                        shared.publish(String::from_utf8_lossy(&buffer[..read]).into_owned());
                    }
                }
            }

            // The pty ended, so the shell is gone or closing. Its status is what
            // the page shows; a shell killed by a signal reports a negative code,
            // which is the convention a terminal emulator already uses.
            let exit_code = child
                .wait()
                .ok()
                .and_then(|status| status.code())
                .unwrap_or(-1);
            *shared
                .exit_code
                .lock()
                .expect("the terminal is not poisoned") = Some(exit_code);
            if !shared.closed.swap(true, Ordering::Relaxed) {
                shared.broadcast(Event::Exit { exit_code });
            }
        });
    }

    /// Subscribe to this terminal's output.
    ///
    /// The returned string is what a page needs to repaint: everything since
    /// `after`, or the whole window when `after` is missing or already rotated out.
    pub fn subscribe(&self, after: Option<u64>) -> (broadcast::Receiver<Event>, String) {
        let replay = self.shared.replay(after);
        let (sender, receiver) = broadcast::channel(OUTPUT_BUFFER);
        self.shared
            .subscribers
            .lock()
            .expect("the terminal is not poisoned")
            .push(sender);
        *self
            .shared
            .detached
            .lock()
            .expect("the terminal is not poisoned") = None;
        (receiver, replay)
    }

    /// Write a page's keystrokes to the shell.
    pub fn write(&self, data: &str) -> Result<(), AppError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(AppError::runtime("the terminal is closed"));
        }
        let mut guard = self.master.lock().expect("the terminal is not poisoned");
        let Some(master) = guard.as_mut() else {
            return Err(AppError::runtime("the terminal is closed"));
        };
        // `OwnedFd` is only a descriptor; writing needs `File`'s `Write` impl.
        let mut file =
            std::fs::File::from(master.try_clone().map_err(|err| {
                AppError::runtime(format!("cannot write to the terminal: {err}"))
            })?);
        file.write_all(data.as_bytes())
            .map_err(|err| AppError::runtime(format!("cannot write to the terminal: {err}")))
    }

    /// Tell the shell its window changed size.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), AppError> {
        let guard = self.master.lock().expect("the terminal is not poisoned");
        let Some(master) = guard.as_ref() else {
            return Err(AppError::runtime("the terminal is closed"));
        };
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the descriptor is open and the struct is initialised.
        let result = unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) };
        if result == -1 {
            return Err(AppError::runtime(format!(
                "cannot resize the terminal: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    /// Whether the shell has exited, and with what.
    pub fn exit_code(&self) -> Option<i32> {
        *self
            .shared
            .exit_code
            .lock()
            .expect("the terminal is not poisoned")
    }

    /// The stream offset the output has reached.
    pub fn offset(&self) -> u64 {
        self.shared.offset.load(Ordering::Relaxed)
    }

    /// The bytes a reconnecting page needs, from `after` when still held.
    pub fn replay(&self, after: Option<u64>) -> String {
        self.shared.replay(after)
    }

    /// Whether a page is watching this terminal.
    pub fn is_watched(&self) -> bool {
        let watching = self
            .shared
            .subscribers
            .lock()
            .map(|list| !list.is_empty())
            .unwrap_or(false);
        let detached = self
            .shared
            .detached
            .lock()
            .expect("the terminal is not poisoned");
        watching || detached.is_none()
    }

    /// A page stopped watching; the reaper may close the terminal.
    pub fn unwatch(&self) {
        let watching = self
            .shared
            .subscribers
            .lock()
            .map(|mut list| {
                list.retain(|sender| sender.receiver_count() > 0);
                !list.is_empty()
            })
            .unwrap_or(false);
        if watching {
            return;
        }
        let mut detached = self
            .shared
            .detached
            .lock()
            .expect("the terminal is not poisoned");
        if detached.is_none() {
            *detached = Some(Instant::now());
        }
    }

    /// How long no page has watched the terminal.
    pub fn detached_for(&self) -> Option<Duration> {
        self.shared
            .detached
            .lock()
            .expect("the terminal is not poisoned")
            .map(|since| since.elapsed())
    }

    /// Whether the pty's foreground process group is not the shell itself.
    ///
    /// A shell at its prompt is its own foreground group; a shell running a build
    /// has the build's. That is the only measure that survives a prompt theme
    /// keeping helper processes alive beside an idle prompt.
    pub fn runs_foreground_program(&self) -> bool {
        let group = self
            .master
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|master| master.as_raw_fd()))
            // SAFETY: `tcgetpgrp` reads the descriptor's foreground group; a bad
            // descriptor answers -1 instead of trapping.
            .map(|fd| unsafe { libc::tcgetpgrp(fd) })
            .unwrap_or(-1);
        group > 0 && group != self.pid
    }

    /// Close the terminal: end the shell, tell every reader, release the pty.
    pub fn close(&self) {
        let already_closed = self.shared.closed.swap(true, Ordering::Relaxed);
        if !already_closed {
            self.shared.broadcast(Event::Closed);
        }

        let pid = self.pid;
        if pid > 0 {
            // The shell leads its session, so the whole group goes: a build it
            // started must not outlive the terminal that started it.
            // SAFETY: the pid is the child this terminal started.
            unsafe {
                libc::kill(-pid, libc::SIGHUP);
                libc::kill(-pid, libc::SIGTERM);
            }
        }
        // Dropping the master wakes the read loop, which reaps the child.
        self.master
            .lock()
            .expect("the terminal is not poisoned")
            .take();
    }
}

/// Open a pty pair, sized for the shell that will use it.
fn open_pty(cols: u16, rows: u16) -> Result<(OwnedFd, OwnedFd), AppError> {
    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let size = libc::winsize {
        ws_row: rows.clamp(MIN_ROWS, MAX_ROWS),
        ws_col: cols.clamp(MIN_COLS, MAX_COLS),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: both descriptors are out-parameters and the size is initialised.
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            &size,
        )
    };
    if result == -1 {
        return Err(AppError::runtime(format!(
            "cannot open a pseudo-terminal: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: `openpty` returned two open descriptors this process owns.
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    // SAFETY: as above.
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    Ok((master, slave))
}

/// The shell to start, and its arguments.
///
/// `$SHELL` first, then the passwd entry, then `/bin/sh`: the order a terminal
/// emulator uses. `-l` makes it a login shell, so the user's profile (and
/// therefore the PATH their own terminal has) is the one the shell gets.
fn shell_command() -> (PathBuf, Vec<String>) {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.trim().is_empty())
        .map(PathBuf::from)
        .or_else(passwd_shell)
        .unwrap_or_else(|| PathBuf::from("/bin/sh"));
    (shell, vec!["-l".to_string()])
}

/// The login shell from the passwd database.
fn passwd_shell() -> Option<PathBuf> {
    let uid = unsafe { libc::getuid() };
    // SAFETY: `getpwuid` returns a pointer into libc's static buffer; it is read
    // immediately and not kept.
    let entry = unsafe { libc::getpwuid(uid) };
    if entry.is_null() {
        return None;
    }
    // SAFETY: the entry is non-null and `pw_shell` points into its allocation.
    let shell = unsafe { std::ffi::CStr::from_ptr((*entry).pw_shell) };
    let shell = shell.to_string_lossy().into_owned();
    (!shell.trim().is_empty()).then(|| PathBuf::from(shell))
}

/// Every live terminal, by id.
#[derive(Default)]
pub struct Registry {
    terminals: Mutex<HashMap<String, Arc<Terminal>>>,
}

impl Registry {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    /// A terminal by id.
    pub fn get(&self, id: &str) -> Option<Arc<Terminal>> {
        self.terminals
            .lock()
            .expect("the terminal registry is not poisoned")
            .get(id)
            .cloned()
    }

    /// Whether the id names a live terminal.
    #[cfg(test)]
    pub fn has(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Insert a started terminal.
    ///
    /// An id already present keeps the terminal that owns it: two pages sharing
    /// an id must not fight over one shell.
    pub fn insert(&self, terminal: Arc<Terminal>) -> bool {
        let mut terminals = self
            .terminals
            .lock()
            .expect("the terminal registry is not poisoned");
        if terminals.contains_key(&terminal.id) {
            return false;
        }
        terminals.insert(terminal.id.clone(), terminal);
        true
    }

    /// How many terminals are open.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.terminals
            .lock()
            .expect("the terminal registry is not poisoned")
            .len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Remove and close a terminal.
    pub fn close(&self, id: &str) -> bool {
        let removed = self
            .terminals
            .lock()
            .expect("the terminal registry is not poisoned")
            .remove(id);
        match removed {
            Some(terminal) => {
                terminal.close();
                true
            }
            None => false,
        }
    }

    /// Every live terminal id.
    #[cfg(test)]
    pub fn ids(&self) -> Vec<String> {
        let mut ids = self
            .terminals
            .lock()
            .expect("the terminal registry is not poisoned")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }

    /// Close every terminal, for shutdown.
    pub fn close_all(&self) {
        let terminals = std::mem::take(
            &mut *self
                .terminals
                .lock()
                .expect("the terminal registry is not poisoned"),
        );
        for terminal in terminals.into_values() {
            terminal.close();
        }
    }

    /// Close the terminals no page has watched for `grace`.
    ///
    /// A shell running a program in the foreground is kept: a page that closed a
    /// build's tab did not ask for the build to stop. A shell merely at its
    /// prompt is closed, which is what keeps a browser that went away from
    /// leaving shells behind. An exited shell is closed at once.
    pub fn reap(&self, grace: Duration) {
        let candidates = self
            .terminals
            .lock()
            .expect("the terminal registry is not poisoned")
            .iter()
            .map(|(id, terminal)| (id.clone(), terminal.clone()))
            .collect::<Vec<_>>();
        for (id, terminal) in candidates {
            if terminal.exit_code().is_some() && !terminal.is_watched() {
                self.close(&id);
                continue;
            }
            let Some(detached) = terminal.detached_for() else {
                continue;
            };
            if detached < grace || terminal.runs_foreground_program() {
                continue;
            }
            self.close(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("a folder")
    }

    #[test]
    fn credentials_are_recognised_by_name() {
        assert!(is_credential("OPENAI_API_KEY"));
        assert!(is_credential("TOKENPLAN_API_KEY"));
        assert!(is_credential("PI_WEB_PASSWORD"));
        assert!(!is_credential("PATH"));
        assert!(!is_credential("API_KEY"));
    }

    #[test]
    fn the_scrubbed_list_covers_the_agents_own_environment() {
        for name in ["PI_SESSION_ID", "PI_MODEL", "PI_PROVIDER"] {
            assert!(SCRUBBED.contains(&name), "{name}");
        }
    }

    #[test]
    fn the_shell_is_a_login_shell() {
        let (_shell, args) = shell_command();
        assert_eq!(args, vec!["-l".to_string()]);
    }

    #[test]
    fn a_pty_has_the_requested_size() {
        let (master, _slave) = open_pty(100, 30).expect("a pty");
        let mut size = libc::winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the descriptor is open and the struct is initialised.
        let result = unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCGWINSZ, &mut size) };
        assert_eq!(result, 0);
        assert_eq!((size.ws_col, size.ws_row), (100, 30));
    }

    #[test]
    fn the_replay_window_trims_at_a_character_boundary() {
        let shared = Shared::new();
        // Fill past the window with multi-byte characters so a naive byte trim
        // would land inside one.
        let chunk = "→".repeat(MAX_BACKLOG / 3 + 100);
        shared.publish(chunk.clone());
        let window = shared.backlog.lock().unwrap().clone();
        assert!(window.len() <= MAX_BACKLOG);
        assert!(window.is_char_boundary(0));
        assert!(
            window.chars().all(|character| character == '→'),
            "a torn character survived"
        );
    }

    #[test]
    fn a_replay_from_an_old_offset_returns_the_whole_window() {
        let shared = Shared::new();
        shared.publish("hello".to_string());
        assert_eq!(shared.replay(None), "hello");
        assert_eq!(shared.replay(Some(3)), "lo");
        // An offset before the window's start cannot be served from it.
        assert_eq!(shared.replay(Some(0)), "hello");
    }

    #[tokio::test]
    async fn a_registry_refuses_a_second_terminal_under_one_id() {
        let dir = temp_dir();
        let registry = Registry::new();
        let path = dir.path().to_path_buf();
        let first = Arc::new(
            tokio::task::spawn_blocking(move || Terminal::spawn("t1", &path, 80, 24))
                .await
                .expect("join")
                .expect("spawn"),
        );
        assert!(registry.insert(first.clone()));
        let path = dir.path().to_path_buf();
        let second = Arc::new(
            tokio::task::spawn_blocking(move || Terminal::spawn("t1", &path, 80, 24))
                .await
                .expect("join")
                .expect("spawn"),
        );
        assert!(!registry.insert(second.clone()));
        assert_eq!(registry.ids(), vec!["t1".to_string()]);
        second.close();
        registry.close_all();
        assert!(registry.is_empty());
    }

    #[tokio::test]
    async fn an_unwatched_terminal_is_reaped_after_the_grace() {
        let dir = temp_dir();
        let registry = Registry::new();
        let path = dir.path().to_path_buf();
        let terminal = Arc::new(
            tokio::task::spawn_blocking(move || Terminal::spawn("t1", &path, 80, 24))
                .await
                .expect("join")
                .expect("spawn"),
        );
        registry.insert(terminal.clone());

        // A freshly spawned terminal is kept: its page may not have connected yet.
        registry.reap(RECONNECT_GRACE);
        assert!(registry.has("t1"));

        // A page that left makes it a candidate once the grace has passed.
        terminal.unwatch();
        assert!(!terminal.is_watched());
        registry.reap(Duration::ZERO);
        assert!(!registry.has("t1"), "an idle terminal is closed");
    }
}
