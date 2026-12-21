//! PTY smoke tests for the interactive TUI (TUI-10).
//!
//! These tests start the real `picro` binary on a pseudo-terminal and drive it
//! with keystrokes, so they cover the parts a `TestBackend` snapshot cannot:
//! entering and leaving the alternate screen, mouse capture, bracketed paste,
//! resize, and SIGINT. The provider is a local `wiremock` server; nothing here
//! touches the network, a real provider, or the user's `~/.pi` (the agent
//! directory and `HOME` point at temporary directories).
//!
//! Everything is `cfg(unix)` because it needs `openpty`, `TIOCSCTTY`, and
//! `SIGWINCH`. On other platforms the module compiles to nothing.
#![cfg(unix)]

use std::io::ErrorKind;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const TEXT_FIXTURE: &str = include_str!("fixtures/sse/openai-text.sse");
const TOOL_FIXTURE: &str = include_str!("fixtures/sse/openai-thinking-tools.sse");

/// How long one startup or interaction step may take.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// The header row every scenario waits for; the version comes from the crate.
const STARTUP_MARKER: &str = concat!("picro v", env!("CARGO_PKG_VERSION"));

/// Alternate screen and mouse capture escape sequences (crossterm).
const ENTER_ALTERNATE_SCREEN: &str = "\x1b[?1049h";
const LEAVE_ALTERNATE_SCREEN: &str = "\x1b[?1049l";
const ENABLE_MOUSE_CAPTURE: &str = "\x1b[?1000h";
const DISABLE_MOUSE_CAPTURE: &str = "\x1b[?1000l";
const ENABLE_BRACKETED_PASTE: &str = "\x1b[?2004h";
const DISABLE_BRACKETED_PASTE: &str = "\x1b[?2004l";

/// One running interactive session plus the directories it may write to.
struct Fixture {
    agent: TempDir,
    home: TempDir,
    project: TempDir,
    _runtime: Option<tokio::runtime::Runtime>,
    _server: Option<wiremock::MockServer>,
}

impl Fixture {
    /// A session with no provider contact, for lifecycle tests.
    fn offline() -> Self {
        Self::with_responses(None)
    }

    /// A session whose provider answers with `body`.
    fn with_text(body: &'static str) -> Self {
        Self::with_responses(Some(vec![body]))
    }

    /// A session whose first request answers with the tool-call fixture and
    /// whose follow-up answers with plain text.
    fn with_tool_then_text() -> Self {
        Self::with_responses(Some(vec![TOOL_FIXTURE, TEXT_FIXTURE]))
    }

    fn with_responses(bodies: Option<Vec<&'static str>>) -> Self {
        let agent = tempfile::tempdir().expect("agent dir");
        let home = tempfile::tempdir().expect("home dir");
        let project = tempfile::tempdir().expect("project dir");
        // The `read` tool in the fixture reads this file; `bash` lists the
        // project directory.
        std::fs::write(
            project.path().join("a.txt"),
            "line one\nline two\nline three\n",
        )
        .expect("write a.txt");
        // `ls` prints one name per line when stdout is not a terminal, so
        // these files give the bash card more than one preview page.
        for index in 1..=15 {
            std::fs::write(project.path().join(format!("part-{index:02}.txt")), "x\n")
                .expect("write part file");
        }

        let mut fixture = Self {
            agent,
            home,
            project,
            _runtime: None,
            _server: None,
        };

        // A dead local endpoint is enough for lifecycle tests, which never
        // send a request; the provider must still resolve so the UI starts.
        let mut base_url = "http://127.0.0.1:9/v1".to_string();
        if let Some(bodies) = bodies {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("runtime");
            let server = runtime.block_on(wiremock::MockServer::start());
            runtime.block_on(async {
                for body in bodies {
                    wiremock::Mock::given(wiremock::matchers::method("POST"))
                        .respond_with(
                            wiremock::ResponseTemplate::new(200)
                                .insert_header("content-type", "text/event-stream")
                                .set_body_raw(body.as_bytes().to_vec(), "text/event-stream"),
                        )
                        .up_to_n_times(1)
                        .mount(&server)
                        .await;
                }
            });
            base_url = format!("{}/v1", server.uri());
            fixture._runtime = Some(runtime);
            fixture._server = Some(server);
        }

        let models = format!(
            r#"{{"providers":{{"faux":{{"api":"openai-completions","baseUrl":"{base_url}","apiKey":"test-key","models":[{{"id":"faux-1","reasoning":true}}]}}}}}}"#
        );
        std::fs::write(fixture.agent.path().join("models.json"), models)
            .expect("write models.json");

        fixture
    }
}

/// A `picro` child process attached to a pseudo-terminal.
struct Pty {
    master: OwnedFd,
    child: Child,
    output: Vec<u8>,
}

impl Pty {
    /// Spawn with the explicit Fullscreen flag, so a regression in the default
    /// mode cannot hide behind the flag (see `spawn_default` for that path).
    fn spawn(fixture: &Fixture, columns: u16, rows: u16) -> Self {
        Self::spawn_with(fixture, columns, rows, &["--tui-mode", "fullscreen"])
    }

    /// Spawn with no `--tui-mode` flag: the default must be Fullscreen.
    fn spawn_default(fixture: &Fixture, columns: u16, rows: u16) -> Self {
        Self::spawn_with(fixture, columns, rows, &[])
    }

    fn spawn_with(fixture: &Fixture, columns: u16, rows: u16, extra: &[&str]) -> Self {
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        // SAFETY: openpty writes both descriptors on success.
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(rc, 0, "openpty failed");
        // SAFETY: the descriptors are newly opened and owned by us.
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        let slave = unsafe { OwnedFd::from_raw_fd(slave) };
        // Close-on-exec keeps one test's pty out of another test's child, which
        // matters because these tests run in parallel in one process.
        set_close_on_exec(master.as_raw_fd());
        set_close_on_exec(slave.as_raw_fd());
        set_window_size(master.as_raw_fd(), columns, rows);

        let stdin = slave.try_clone().expect("clone slave for stdin");
        let stdout = slave.try_clone().expect("clone slave for stdout");
        let stderr = slave.try_clone().expect("clone slave for stderr");

        let mut command = Command::new(env!("CARGO_BIN_EXE_picro"));
        command
            .current_dir(fixture.project.path())
            .env_clear()
            .env("TERM", "xterm-256color")
            .env("HOME", fixture.home.path())
            .env("PI_CODING_AGENT_DIR", fixture.agent.path())
            .env(
                "PATH",
                std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
            )
            .args(["--model", "faux-1", "--no-context-files", "--no-approve"])
            .args(extra)
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        // SAFETY: setsid/ioctl only affect the forked child before exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The inherited stdin is the PTY slave; make it controlling.
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = command.spawn().expect("spawn picro on the PTY");
        // The parent must drop its slave copies, or reads never see EOF.
        drop(command);
        Self {
            master,
            child,
            output: Vec::new(),
        }
    }

    /// Raw output, including escape sequences.
    fn raw(&self) -> String {
        String::from_utf8_lossy(&self.output).into_owned()
    }

    /// Visible text with escape sequences and whitespace removed.
    ///
    /// A terminal frame is a diff: unchanged cells (including a space between
    /// two words) are written once, and later frames may continue a word after
    /// a cursor-position sequence. Removing escapes and whitespace makes a
    /// visible phrase matchable no matter how it was split across frames.
    fn visible(&self) -> String {
        normalize_visible(&self.output)
    }

    fn raw_contains(&self, needle: &str) -> bool {
        self.raw().contains(needle)
    }

    /// Wait until the visible text contains `needle` (whitespace-insensitive).
    fn wait_for(&mut self, needle: &str, timeout: Duration) {
        self.wait_for_any(&[needle], timeout);
    }

    /// Wait until the visible text matches any of `needles`, returning the one
    /// that matched.
    fn wait_for_any(&mut self, needles: &[&str], timeout: Duration) -> String {
        let normalized: Vec<String> = needles.iter().map(|n| normalize_text(n)).collect();
        let deadline = Instant::now() + timeout;
        loop {
            let visible = self.visible();
            if let Some(index) = normalized.iter().position(|n| visible.contains(n)) {
                return needles[index].to_string();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for any of {needles:?}\n--- visible ---\n{}",
                visible_tail(&self.output)
            );
            self.pump(remaining.min(Duration::from_millis(50)));
        }
    }

    /// Wait until the raw output contains an escape sequence.
    fn wait_for_raw(&mut self, needle: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.raw_contains(needle) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for {needle:?}\n--- visible ---\n{}",
                visible_tail(&self.output)
            );
            self.pump(remaining.min(Duration::from_millis(50)));
        }
    }

    fn write(&mut self, bytes: &str) {
        let mut written = 0;
        while written < bytes.len() {
            // SAFETY: the buffer and length are valid.
            let rc = unsafe {
                libc::write(
                    self.master.as_raw_fd(),
                    bytes[written..].as_ptr().cast(),
                    bytes.len() - written,
                )
            };
            if rc < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == ErrorKind::Interrupted {
                    continue;
                }
                panic!("writing to the PTY failed: {error}");
            }
            written += rc as usize;
        }
    }

    fn resize(&mut self, columns: u16, rows: u16) {
        set_window_size(self.master.as_raw_fd(), columns, rows);
        // SAFETY: SIGWINCH to our own child process group.
        let rc = unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGWINCH) };
        assert_eq!(rc, 0, "SIGWINCH failed");
    }

    /// Resize until the child redraws for the new size.
    ///
    /// `TIOCSWINSZ` is enough on its own: the kernel signals the child *and* the
    /// renderer re-reads the size on its next tick, so the redraw is guaranteed
    /// even if a `SIGWINCH` is lost during startup. The size is re-applied a few
    /// times only as a safety net, never in a tight loop, because a burst of
    /// window-change signals upsets crossterm's event reader.
    fn resize_until(&mut self, columns: u16, rows: u16, marker: &str) {
        const ATTEMPTS: usize = 5;
        for attempt in 1..=ATTEMPTS {
            self.resize(columns, rows);
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if self.raw_contains(marker) {
                    return;
                }
                self.pump(Duration::from_millis(50));
            }
            assert!(
                attempt < ATTEMPTS,
                "timed out waiting for {marker:?} after resizing to {columns}x{rows}\n--- visible ---\n{}",
                visible_tail(&self.output)
            );
        }
    }

    fn interrupt(&mut self) {
        // SAFETY: SIGINT to our own child.
        let rc = unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGINT) };
        assert_eq!(rc, 0, "SIGINT failed");
    }

    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Drain the PTY until the child exits, then return its status.
    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("child status") {
                // Drain whatever is still buffered before returning.
                while self.pump(Duration::from_millis(20)) {}
                return status;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "the child did not exit in time\n--- visible ---\n{}\n--- output ---\n{}",
                visible_tail(&self.output),
                tail(&self.output)
            );
            self.pump(remaining.min(Duration::from_millis(50)));
        }
    }

    /// Read once if data is available. Returns whether anything was read.
    fn pump(&mut self, timeout: Duration) -> bool {
        let fd = self.master.as_raw_fd();
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = i32::try_from(timeout.as_millis())
            .unwrap_or(i32::MAX)
            .max(1);
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, millis) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                return false;
            }
            panic!("poll on the PTY failed: {error}");
        }
        if ready == 0 {
            return false;
        }

        let mut buffer = [0u8; 8192];
        // SAFETY: the buffer outlives the read call.
        let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if read > 0 {
            self.output.extend_from_slice(&buffer[..read as usize]);
            return true;
        }
        if read == 0 {
            return false;
        }
        let error = std::io::Error::last_os_error();
        // A closed slave surfaces as EIO on Linux; anything else real is fatal.
        if matches!(error.raw_os_error(), Some(libc::EIO) | Some(libc::EAGAIN)) {
            return false;
        }
        panic!("reading from the PTY failed: {error}");
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// Mark `fd` close-on-exec so child processes never inherit it.
fn set_close_on_exec(fd: libc::c_int) {
    // SAFETY: fcntl only touches the flags of an fd we own.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert!(flags >= 0, "F_GETFD failed");
    // SAFETY: same fd, valid flags.
    let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
    assert_eq!(rc, 0, "F_SETFD failed");
}

fn set_window_size(fd: libc::c_int, columns: u16, rows: u16) {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ copies a winsize from the pointer.
    let rc = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &size) };
    assert_eq!(rc, 0, "TIOCSWINSZ failed");
}

/// Last few kilobytes of PTY output, for failure messages.
fn tail(output: &[u8]) -> String {
    let start = output.len().saturating_sub(4_000);
    String::from_utf8_lossy(&output[start..]).into_owned()
}

/// Last few kilobytes of visible text, for failure messages.
fn visible_tail(output: &[u8]) -> String {
    let text = normalize_visible(output);
    // Slice at a char boundary: the tail may start inside a multi-byte glyph.
    let start = text
        .char_indices()
        .map(|(index, _)| index)
        .find(|index| text.len() - index <= 1_500)
        .unwrap_or(text.len());
    text[start..].to_string()
}

/// Strip ANSI escape sequences and whitespace from `text`.
fn normalize_text(text: &str) -> String {
    normalize_visible(text.as_bytes())
}

/// Strip CSI/OSC escape sequences plus every ASCII control and whitespace
/// byte, so a phrase split by a cursor move still matches.
fn normalize_visible(output: &[u8]) -> String {
    let mut kept = Vec::with_capacity(output.len());
    let mut index = 0;
    while index < output.len() {
        let byte = output[index];
        if byte == 0x1b {
            index += 1;
            if index >= output.len() {
                break;
            }
            match output[index] {
                b'[' => {
                    index += 1;
                    while index < output.len() && !(0x40..=0x7e).contains(&output[index]) {
                        index += 1;
                    }
                    index += 1;
                }
                b']' => {
                    index += 1;
                    while index < output.len() {
                        if output[index] == 0x07 {
                            index += 1;
                            break;
                        }
                        if output[index] == 0x1b
                            && index + 1 < output.len()
                            && output[index + 1] == b'\\'
                        {
                            index += 2;
                            break;
                        }
                        index += 1;
                    }
                }
                _ => index += 1,
            }
            continue;
        }
        if byte.is_ascii_whitespace() || byte < 0x20 || byte == 0x7f {
            index += 1;
            continue;
        }
        kept.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&kept).into_owned()
}

#[test]
fn pty_defaults_to_fullscreen_without_the_flag() {
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn_default(&fixture, 80, 24);

    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    // No `--tui-mode` and no `tuiMode` setting: Fullscreen is the default, so
    // the alternate screen and mouse capture must be entered anyway.
    pty.wait_for_raw(ENTER_ALTERNATE_SCREEN, STEP_TIMEOUT);
    pty.wait_for_raw(ENABLE_MOUSE_CAPTURE, STEP_TIMEOUT);

    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));
    assert!(pty.raw_contains(LEAVE_ALTERNATE_SCREEN));
    assert!(pty.raw_contains(DISABLE_MOUSE_CAPTURE));
}

#[test]
fn pty_startup_and_quit_restore_alternate_screen_and_mouse() {
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn(&fixture, 80, 24);

    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    pty.wait_for_raw(ENTER_ALTERNATE_SCREEN, STEP_TIMEOUT);
    pty.wait_for_raw(ENABLE_MOUSE_CAPTURE, STEP_TIMEOUT);
    pty.wait_for_raw(ENABLE_BRACKETED_PASTE, STEP_TIMEOUT);
    pty.wait_for("faux/faux-1", STEP_TIMEOUT);

    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));

    let output = pty.raw();
    assert!(
        output.contains(LEAVE_ALTERNATE_SCREEN),
        "output:\n{}",
        tail(output.as_bytes())
    );
    assert!(
        output.contains(DISABLE_MOUSE_CAPTURE),
        "output:\n{}",
        tail(output.as_bytes())
    );
    assert!(
        output.contains(DISABLE_BRACKETED_PASTE),
        "output:\n{}",
        tail(output.as_bytes())
    );
    // Raw mode is restored through the termios attributes: the final leave
    // must come after the enter.
    let entered = output.rfind(ENTER_ALTERNATE_SCREEN).expect("entered");
    let left = output.rfind(LEAVE_ALTERNATE_SCREEN).expect("left");
    assert!(left > entered, "alternate screen was left after entering");
}

#[test]
fn pty_streams_text_and_starts_a_new_session() {
    let fixture = Fixture::with_text(TEXT_FIXTURE);
    let mut pty = Pty::spawn(&fixture, 80, 24);

    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    pty.write("hi\r");
    pty.wait_for("Hello, world", STEP_TIMEOUT);

    pty.write("/new\r");
    pty.wait_for("new session:", STEP_TIMEOUT);
    assert!(pty.is_running(), "the UI stays open after /new");

    pty.write("\u{3}"); // Ctrl+C on an empty editor exits.
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));
    assert!(pty.raw_contains(LEAVE_ALTERNATE_SCREEN));
}

#[test]
fn pty_runs_a_tool_call_and_accepts_ctrl_o_and_ctrl_t() {
    let fixture = Fixture::with_tool_then_text();
    let mut pty = Pty::spawn(&fixture, 80, 24);

    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    pty.write("hi\r");
    // The fixture streams reasoning, text, and two tool calls, then a text
    // answer. Only rows inside the viewport are written to the terminal, so
    // assertions use the blocks that are visible at the end of the turn.
    pty.wait_for("bash $ ls", STEP_TIMEOUT);
    pty.wait_for("Hello, world", STEP_TIMEOUT);
    // The newest card is the bash card; its output is longer than one preview
    // page, so expansion has an observable effect.
    pty.wait_for("Ctrl+O to expand", STEP_TIMEOUT);
    assert!(!pty.visible().contains(&normalize_text("part-15.txt")));

    pty.write("\u{f}"); // Ctrl+O expands the newest card.
    pty.wait_for("part-15.txt", STEP_TIMEOUT);

    // The thinking block starts expanded above the tool cards; fold it and
    // scroll home so the collapsed summary row is on screen.
    pty.write("\u{14}"); // Ctrl+T
    pty.write("g"); // Home while the editor is empty.
    pty.wait_for("▸ thinking (1 line)", STEP_TIMEOUT);
    assert!(pty.is_running());

    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));
}

#[test]
fn pty_lists_sessions_and_starts_a_new_one() {
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn(&fixture, 80, 24);

    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    pty.write("/resume\r");
    // The picker is a menu: with no sessions in the directory there is nothing
    // to list, and the error names the folder instead of a numbered prompt.
    let listed = pty.wait_for_any(&["no sessions in", "Resume a session"], STEP_TIMEOUT);
    assert!(
        listed == "no sessions in" || listed == "Resume a session",
        "unexpected /resume output:\n{}",
        tail(&pty.output)
    );
    // Esc dismisses the menu, so the next command reaches the editor.
    pty.write("\u{1b}");
    pty.pump(Duration::from_millis(200));

    pty.write("/new\r");
    pty.wait_for("new session:", STEP_TIMEOUT);

    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));
}

#[test]
fn pty_opens_a_model_menu_that_selects_with_enter() {
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn(&fixture, 80, 24);

    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    pty.write("/model\r");
    let menu = pty.wait_for_any(&["Select a model", "no models available"], STEP_TIMEOUT);
    assert_eq!(menu, "Select a model", "output:\n{}", tail(&pty.output));
    // The hint names the keys, so the menu explains itself.
    pty.wait_for("Enter select", STEP_TIMEOUT);

    // Enter takes the highlighted row and closes the menu.
    pty.write("\r");
    pty.wait_for("model:", STEP_TIMEOUT);

    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));
}

#[test]
fn pty_resize_redraws_without_losing_the_ui() {
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn(&fixture, 80, 24);
    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    // The cursor sits in the editor content row; its absolute row proves the
    // frame was laid out for the current terminal size.
    pty.wait_for_raw("\x1b[21;2H", STEP_TIMEOUT);

    pty.resize_until(40, 15, "\x1b[12;2H");
    assert!(pty.is_running(), "the UI survives a narrow resize");

    pty.resize_until(120, 40, "\x1b[37;2H");
    assert!(pty.is_running(), "the UI survives a wide resize");

    // End with a signal instead of a keystroke: keystroke handling is covered
    // by the tests that do not resize, and this path additionally proves the
    // terminal is restored after a resize.
    pty.interrupt();
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(130), "output:\n{}", tail(&pty.output));
    assert!(pty.raw_contains(LEAVE_ALTERNATE_SCREEN));
    assert!(pty.raw_contains(DISABLE_MOUSE_CAPTURE));
    assert!(pty.raw_contains(DISABLE_BRACKETED_PASTE));
}

/// Session ids under `agent`, read back from the session file names.
fn session_ids(agent: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let Ok(roots) = std::fs::read_dir(agent.join("sessions")) else {
        return ids;
    };
    for root in roots.flatten() {
        let Ok(files) = std::fs::read_dir(root.path()) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if let Some((_, id)) = stem.split_once('_') {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

#[test]
fn pty_prints_a_resume_hint_after_a_normal_quit() {
    let fixture = Fixture::with_text(TEXT_FIXTURE);
    let mut pty = Pty::spawn(&fixture, 80, 24);
    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    // A prompt: a new session writes no file until its first conversation
    // message, and the hint needs a file to name.
    pty.write("hi\r");
    pty.wait_for("Hello, world", STEP_TIMEOUT);

    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));

    // The hint is written after the terminal is restored, so it reaches the
    // scrollback as plain text instead of the alternate screen.
    let visible = pty.visible();
    assert!(
        visible.contains(&normalize_text("To resume this session: picro --session")),
        "--- visible ---\n{}",
        visible_tail(&pty.output)
    );
    let output = pty.raw();
    let ids = session_ids(fixture.agent.path());
    assert!(!ids.is_empty(), "the run persisted a session file");
    assert!(
        ids.iter()
            .any(|id| output.contains(&format!("--session {id}"))),
        "the hint names a persisted session id {ids:?}\n--- output ---\n{}",
        tail(output.as_bytes())
    );
}

#[test]
fn pty_prints_no_resume_hint_when_nothing_was_said() {
    // Opening the UI and quitting without a message leaves no session file, so
    // there is nothing to resume and nothing to print.
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn(&fixture, 80, 24);
    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);

    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));

    assert!(
        session_ids(fixture.agent.path()).is_empty(),
        "a run with no conversation writes no session file"
    );
    assert!(
        !pty.raw().contains("To resume this session"),
        "--- output ---\n{}",
        tail(pty.raw().as_bytes())
    );
}

#[test]
fn pty_resume_hint_reopens_the_session() {
    let fixture = Fixture::with_text(TEXT_FIXTURE);
    let mut pty = Pty::spawn(&fixture, 80, 24);
    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    pty.write("hi\r");
    pty.wait_for("Hello, world", STEP_TIMEOUT);
    pty.write("/quit\r");
    pty.wait_exit(STEP_TIMEOUT);

    let ids = session_ids(fixture.agent.path());
    let id = ids.first().expect("a persisted session");

    // The printed command must be usable as-is: resuming that id replays the
    // transcript of the first run.
    let mut resumed = Pty::spawn_with(&fixture, 80, 24, &["--session", id]);
    resumed.wait_for("Hello, world", STEP_TIMEOUT);
    resumed.write("/quit\r");
    let status = resumed.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&resumed.output));
}

#[test]
fn pty_resume_hint_includes_a_custom_session_dir() {
    let fixture = Fixture::with_text(TEXT_FIXTURE);
    let dir = fixture.agent.path().join("my sessions");
    std::fs::create_dir_all(&dir).expect("session dir");
    let dir = dir.to_str().expect("utf-8 path").to_string();

    let mut pty = Pty::spawn_with(&fixture, 80, 24, &["--session-dir", &dir]);
    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    // The hint names a file, so the session needs one conversation message.
    pty.write("hi\r");
    pty.wait_for("Hello, world", STEP_TIMEOUT);
    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));

    let visible = pty.visible();
    assert!(
        visible.contains(&normalize_text("picro --session-dir '")),
        "--- visible ---\n{}",
        visible_tail(&pty.output)
    );
    assert!(
        session_ids(fixture.agent.path()).is_empty(),
        "the default session dir stays empty"
    );
}

#[test]
fn pty_no_session_run_prints_no_hint() {
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn_with(&fixture, 80, 24, &["--no-session"]);
    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);
    pty.write("/quit\r");
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(0), "output:\n{}", tail(&pty.output));

    assert!(
        !pty.visible()
            .contains(&normalize_text("To resume this session")),
        "--- visible ---\n{}",
        visible_tail(&pty.output)
    );
}

#[test]
fn pty_sigint_restores_the_terminal_and_exits_130() {
    let fixture = Fixture::offline();
    let mut pty = Pty::spawn(&fixture, 80, 24);
    pty.wait_for(STARTUP_MARKER, STEP_TIMEOUT);

    pty.interrupt();
    let status = pty.wait_exit(STEP_TIMEOUT);
    assert_eq!(status.code(), Some(130), "output:\n{}", tail(&pty.output));

    let output = pty.raw();
    assert!(
        output.contains(LEAVE_ALTERNATE_SCREEN),
        "output:\n{}",
        tail(output.as_bytes())
    );
    assert!(
        output.contains(DISABLE_MOUSE_CAPTURE),
        "output:\n{}",
        tail(output.as_bytes())
    );
    assert!(
        output.contains(DISABLE_BRACKETED_PASTE),
        "output:\n{}",
        tail(output.as_bytes())
    );
    // An interrupted run is not a normal quit, so it stays silent like pi.
    assert!(
        !pty.visible()
            .contains(&normalize_text("To resume this session")),
        "--- visible ---\n{}",
        visible_tail(&pty.output)
    );
}
