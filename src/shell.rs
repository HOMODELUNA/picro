//! `!command` and RPC `bash` execution (spec sections 11.9 and 18.7).
//!
//! This is deliberately separate from the `bash` tool: it injects no `PI_*`
//! variables, keeps the full untruncated output, and only the UI decides how
//! many preview lines to show. Output is merged in arrival order.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::AppError;
use crate::tools::{ShellSettings, resolve_shell};

/// Output lines shown in the transcript before a redirect hint.
pub const DISPLAY_LINES: usize = 200;

/// Variables owned by the bash tool. They are removed from the inherited
/// environment so a stale parent value cannot leak into a `!` command.
const MANAGED_ENVIRONMENT: [&str; 7] = [
    "AI_AGENT",
    "PI_CODING_AGENT",
    "PI_PROVIDER",
    "PI_MODEL",
    "PI_REASONING_LEVEL",
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
];

const KILL_GRACE: Duration = Duration::from_secs(2);
const DRAIN_GRACE: Duration = Duration::from_millis(500);

/// Complete result of one `!` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Complete, untruncated output.
    pub output: String,
    pub exit_code: Option<i32>,
    pub cancelled: bool,
}

impl Outcome {
    /// Whether the UI should mark the result as an error.
    pub fn is_error(&self) -> bool {
        self.cancelled || self.exit_code != Some(0)
    }
}

/// Run `command` in `cwd` with the configured shell.
pub async fn execute(
    cwd: &Path,
    shell: &ShellSettings,
    command: &str,
    cancel: CancellationToken,
) -> Result<Outcome, AppError> {
    if !cwd.is_dir() {
        return Err(AppError::runtime(format!(
            "working directory does not exist: {}",
            cwd.display()
        )));
    }

    let shell_path = resolve_shell(
        shell.path.as_deref(),
        std::env::var("SHELL").ok().as_deref(),
    );
    let command = compose_command(shell.command_prefix.as_deref(), command);

    let mut cmd = Command::new(&shell_path);
    cmd.arg("-c")
        .arg(&command)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for key in MANAGED_ENVIRONMENT {
        cmd.env_remove(key);
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|err| {
        AppError::runtime(format!("cannot start {}: {err}", shell_path.display()))
    })?;
    let pid = child.id();
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(AppError::runtime("cannot capture the command output"));
    };

    let buffer = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        tokio::spawn(drain(stdout, Arc::clone(&buffer))),
        tokio::spawn(drain(stderr, Arc::clone(&buffer))),
    ];

    let status = tokio::select! {
        status = child.wait() => status.map_err(|err| AppError::runtime(format!("cannot wait for the command: {err}")))?,
        () = cancel.cancelled() => {
            terminate(&mut child, pid, KILL_GRACE).await;
            finish_readers(readers).await;
            return Ok(Outcome {
                output: String::from_utf8_lossy(&take_output(&buffer)).into_owned(),
                exit_code: None,
                cancelled: true,
            });
        }
    };

    finish_readers(readers).await;
    Ok(Outcome {
        output: String::from_utf8_lossy(&take_output(&buffer)).into_owned(),
        exit_code: status.code(),
        cancelled: false,
    })
}

/// The first [`DISPLAY_LINES`] output lines and the number hidden.
pub fn display_lines(output: &str) -> (Vec<&str>, usize) {
    let lines = output.lines().collect::<Vec<_>>();
    if lines.len() <= DISPLAY_LINES {
        (lines, 0)
    } else {
        (lines[..DISPLAY_LINES].to_vec(), lines.len() - DISPLAY_LINES)
    }
}

/// Hint shown when the UI preview hides output lines.
pub fn truncation_hint(hidden: usize) -> String {
    format!("… {hidden} more lines hidden; redirect output to a file for the full result")
}

/// The user message that enters the model context for `!command`.
pub fn context_message(command: &str, outcome: &Outcome) -> String {
    let exit_code = outcome
        .exit_code
        .map_or_else(|| "none".to_string(), |code| code.to_string());
    format!(
        "<bashExecution>\n<command>{command}</command>\n<exitCode>{exit_code}</exitCode>\n<output>\n{}\n</output>\n</bashExecution>",
        outcome.output
    )
}

fn compose_command(prefix: Option<&str>, command: &str) -> String {
    match prefix {
        Some(prefix) if !prefix.trim().is_empty() => {
            format!("{}\n{command}", prefix.trim_end())
        }
        _ => command.to_string(),
    }
}

#[cfg(unix)]
async fn terminate(child: &mut Child, pid: Option<u32>, grace: Duration) {
    if let Some(pid) = pid {
        // SAFETY: negative PID targets the process group created by
        // `process_group(0)` before exec.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
    }
    let exited = tokio::time::timeout(grace, child.wait()).await.is_ok();
    if let Some(pid) = pid {
        // SAFETY: see above; SIGKILL removes grandchildren that ignore SIGTERM.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    if !exited {
        let _ = child.wait().await;
    }
}

#[cfg(not(unix))]
async fn terminate(child: &mut Child, _pid: Option<u32>, grace: Duration) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(grace, child.wait()).await;
}

async fn drain<R>(mut reader: R, sink: Arc<Mutex<Vec<u8>>>)
where
    R: AsyncRead + Unpin,
{
    let mut chunk = [0u8; 8 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => sink
                .lock()
                .expect("output buffer is not poisoned")
                .extend_from_slice(&chunk[..read]),
        }
    }
}

async fn finish_readers(readers: [JoinHandle<()>; 2]) {
    for reader in readers {
        let abort = reader.abort_handle();
        if tokio::time::timeout(DRAIN_GRACE, reader).await.is_err() {
            abort.abort();
        }
    }
}

fn take_output(buffer: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
    std::mem::take(&mut *buffer.lock().expect("output buffer is not poisoned"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context_shell() -> ShellSettings {
        ShellSettings::default()
    }

    #[tokio::test]
    async fn merges_stdout_stderr_and_reports_the_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = execute(
            dir.path(),
            &context_shell(),
            "echo first; echo second >&2; exit 3",
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert_eq!(outcome.exit_code, Some(3));
        assert!(!outcome.cancelled);
        assert!(outcome.is_error());
        assert!(outcome.output.contains("first"));
        assert!(outcome.output.contains("second"));
    }

    #[tokio::test]
    async fn runs_in_the_session_cwd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "here").unwrap();
        let outcome = execute(
            dir.path(),
            &context_shell(),
            "cat note.txt",
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(outcome.output, "here");
    }

    #[tokio::test]
    async fn inherited_pi_variables_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: this is the only test that mutates the process environment.
        // Other tests may spawn commands concurrently but do not inspect PI_*.
        let previous = std::env::var_os("PI_MODEL");
        unsafe { std::env::set_var("PI_MODEL", "stale-parent-model") };
        let outcome = execute(
            dir.path(),
            &context_shell(),
            "env | grep '^PI_' || true",
            CancellationToken::new(),
        )
        .await
        .unwrap();
        match previous {
            Some(value) => unsafe { std::env::set_var("PI_MODEL", value) },
            None => unsafe { std::env::remove_var("PI_MODEL") },
        }

        assert!(!outcome.is_error(), "{}", outcome.output);
        assert!(
            outcome.output.trim().is_empty(),
            "unexpected PI_ variables: {}",
            outcome.output
        );
    }

    #[tokio::test]
    async fn cancellation_terminates_the_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            token.cancel();
        });

        let started = std::time::Instant::now();
        let outcome = execute(dir.path(), &context_shell(), "sleep 30", cancel)
            .await
            .unwrap();
        assert!(outcome.cancelled);
        assert!(outcome.is_error());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the command was not terminated promptly"
        );
    }

    #[tokio::test]
    async fn output_is_not_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = execute(
            dir.path(),
            &context_shell(),
            "seq 1 500",
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(outcome.output.lines().count(), 500);
        assert!(outcome.output.trim_end().ends_with("500"));
    }

    #[test]
    fn display_keeps_the_first_two_hundred_lines_and_counts_the_rest() {
        let output = (0..250)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (shown, hidden) = display_lines(&output);
        assert_eq!(shown.len(), DISPLAY_LINES);
        assert_eq!(shown[0], "line 0");
        assert_eq!(shown[DISPLAY_LINES - 1], "line 199");
        assert_eq!(hidden, 50);
        assert!(truncation_hint(hidden).contains("redirect output to a file"));
    }

    #[test]
    fn context_messages_carry_the_command_and_full_output() {
        let outcome = Outcome {
            output: "full\noutput".to_string(),
            exit_code: Some(2),
            cancelled: false,
        };
        let message = context_message("echo full", &outcome);
        assert!(message.contains("<bashExecution>"));
        assert!(message.contains("<command>echo full</command>"));
        assert!(message.contains("full\noutput"));
        assert!(message.contains("<exitCode>2</exitCode>"));
    }

    #[tokio::test]
    async fn a_missing_cwd_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone");
        let err = execute(&missing, &context_shell(), "true", CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("working directory does not exist"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_removes_the_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            token.cancel();
        });

        let outcome = execute(
            dir.path(),
            &context_shell(),
            "(trap '' TERM; sleep 30) & echo $! > child.pid; sleep 30",
            cancel,
        )
        .await
        .unwrap();
        assert!(outcome.cancelled);

        let pid = std::fs::read_to_string(dir.path().join("child.pid")).unwrap();
        let shutdown = execute(
            dir.path(),
            &context_shell(),
            &format!("kill -0 {}", pid.trim()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        if shutdown.exit_code == Some(0) {
            // SIGKILL is delivered synchronously, but the grandchild stays a
            // zombie until its new parent (init or a subreaper) reaps it, and
            // `kill -0` succeeds on zombies. Poll instead of racing the reap.
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(25)).await;
                let check = execute(
                    dir.path(),
                    &context_shell(),
                    &format!("kill -0 {}", pid.trim()),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
                if check.exit_code != Some(0) {
                    return;
                }
            }
            panic!("the background grandchild survived: {}", shutdown.output);
        }
    }
}
