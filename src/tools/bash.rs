//! The `bash` tool (spec sections 8.3 and 8.6).
//!
//! The command runs as `<shell> -c <prefix + command>` in the session working
//! directory. stdout and stderr are drained concurrently into one buffer, so the
//! model sees their combined output; only the final, tail-truncated text is
//! returned. A timeout or a cancellation terminates the whole process group on
//! Unix (`SIGTERM`, then `SIGKILL` two seconds later). Non-zero exit codes,
//! timeouts, and aborts are `isError` results with an explanatory last line.

use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, truncate_tail};
use super::{Tool, ToolContext, ToolFuture, ToolOutput};

/// Description advertised for the `bash` tool (spec section 8.3).
pub const BASH_DESCRIPTION: &str = "Execute a bash command in the current working directory. Returns stdout and stderr. Output is truncated to last 2000 lines or 50KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.";

/// Short summary advertised in the system prompt's `<tools>` section.
pub const BASH_SUMMARY: &str = "Execute bash commands (ls, grep, find, etc.)";

/// Variables this tool owns in the child environment (spec section 5.7).
const MANAGED_ENVIRONMENT: [&str; 7] = [
    "AI_AGENT",
    "PI_CODING_AGENT",
    "PI_PROVIDER",
    "PI_MODEL",
    "PI_REASONING_LEVEL",
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
];

/// Grace period between `SIGTERM` and `SIGKILL` (spec section 8.3).
pub const KILL_GRACE: Duration = Duration::from_secs(2);

/// How long to wait for the output pipes once the process is gone.
///
/// A background grandchild may keep the pipes open after the command exits; the
/// collected output so far is what the model gets.
const DRAIN_GRACE: Duration = Duration::from_millis(500);

/// Shell configuration taken from `settings.json` (spec section 5.3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellSettings {
    /// `shellPath`: replaces `$SHELL` and the built-in fallbacks.
    pub path: Option<String>,
    /// `shellCommandPrefix`: prepended to every command, separated by a newline.
    pub command_prefix: Option<String>,
}

impl ShellSettings {
    pub fn new(path: Option<String>, command_prefix: Option<String>) -> Self {
        Self {
            path,
            command_prefix,
        }
    }
}

/// Resolve the shell: configured path, then `$SHELL`, then `/bin/bash`, then
/// `/bin/sh`. Blank values are ignored.
pub fn resolve_shell(configured: Option<&str>, env_shell: Option<&str>) -> PathBuf {
    let configured = configured.filter(|path| !path.trim().is_empty());
    let env_shell = env_shell.filter(|path| !path.trim().is_empty());

    if let Some(path) = configured.or(env_shell) {
        return PathBuf::from(path);
    }

    for fallback in ["/bin/bash", "/bin/sh"] {
        if std::path::Path::new(fallback).exists() {
            return PathBuf::from(fallback);
        }
    }
    PathBuf::from("/bin/sh")
}

/// The built-in `bash` tool.
#[derive(Debug, Clone, Copy, Default)]
pub struct BashTool;

#[derive(Debug, Deserialize)]
struct BashArguments {
    command: String,
    #[serde(default)]
    timeout: Option<f64>,
}

impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn summary(&self) -> &str {
        BASH_SUMMARY
    }

    fn description(&self) -> &str {
        BASH_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "Shell command to execute"
                },
                "timeout": {
                    "type": "number",
                    "description": "Timeout in seconds (optional, no default timeout)"
                }
            },
            "required": ["command"]
        })
    }

    fn execute<'a>(&'a self, context: ToolContext, arguments: Value) -> ToolFuture<'a> {
        Box::pin(async move {
            let arguments: BashArguments = match serde_json::from_value(arguments) {
                Ok(arguments) => arguments,
                Err(err) => {
                    return ToolOutput::error(format!("Invalid arguments for tool bash: {err}"));
                }
            };
            run(&context, arguments).await
        })
    }
}

/// How the wait for the child ended.
enum Outcome {
    /// The child exited on its own.
    Exited(std::io::Result<ExitStatus>),
    /// The requested timeout expired first.
    TimedOut,
    /// The caller cancelled first.
    Aborted,
}

async fn run(context: &ToolContext, arguments: BashArguments) -> ToolOutput {
    let timeout = match arguments.timeout {
        None => None,
        Some(seconds) if seconds.is_finite() && seconds > 0.0 => {
            Some(Duration::from_secs_f64(seconds))
        }
        Some(_) => {
            return ToolOutput::error(
                "Invalid arguments for tool bash: timeout must be a positive number of seconds",
            );
        }
    };

    if !context.cwd.is_dir() {
        return ToolOutput::error(format!(
            "Working directory does not exist: {}",
            context.cwd.display()
        ));
    }

    let shell = resolve_shell(
        context.shell.path.as_deref(),
        std::env::var("SHELL").ok().as_deref(),
    );
    let command = compose_command(context.shell.command_prefix.as_deref(), &arguments.command);

    let mut cmd = Command::new(&shell);
    cmd.arg("-c")
        .arg(&command)
        .current_dir(&context.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Child processes must see this turn's context, not stale values inherited
    // from a parent that happens to be an agent as well.
    for key in MANAGED_ENVIRONMENT {
        cmd.env_remove(key);
    }
    for (key, value) in environment(context) {
        cmd.env(key, value);
    }
    // Put the command in its own process group so termination reaches its
    // children too (spec section 8.3).
    #[cfg(unix)]
    cmd.process_group(0);

    // A just-written executable can briefly report ETXTBSY on some
    // filesystems while its last writer is closing. Retry that transient case
    // instead of failing the tool.
    let mut attempts = 0;
    let mut child = loop {
        match cmd.spawn() {
            Ok(child) => break child,
            Err(err) if err.raw_os_error() == Some(26) && attempts < 3 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(err) => {
                return ToolOutput::error(format!("Failed to start {}: {err}", shell.display()));
            }
        }
    };

    let pid = child.id();
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return ToolOutput::error("Cannot capture the command output");
    };

    let buffer = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        tokio::spawn(drain(stdout, Arc::clone(&buffer))),
        tokio::spawn(drain(stderr, Arc::clone(&buffer))),
    ];

    let outcome = wait(&mut child, timeout, context.cancel.clone()).await;
    let (timed_out, aborted) = match outcome {
        Outcome::Exited(Ok(status)) => {
            finish_readers(readers).await;
            return render(
                &take_output(&buffer),
                Some(status),
                false,
                false,
                arguments.timeout,
            );
        }
        Outcome::Exited(Err(err)) => {
            finish_readers(readers).await;
            return ToolOutput::error(format!("Failed to wait for the command: {err}"));
        }
        Outcome::TimedOut => {
            // The timer can win the race against a command that has just
            // exited; re-check before reporting a timeout.
            match child.try_wait() {
                Ok(Some(status)) => {
                    finish_readers(readers).await;
                    return render(
                        &take_output(&buffer),
                        Some(status),
                        false,
                        false,
                        arguments.timeout,
                    );
                }
                Ok(None) => (true, false),
                Err(err) => {
                    finish_readers(readers).await;
                    return ToolOutput::error(format!("Failed to wait for the command: {err}"));
                }
            }
        }
        Outcome::Aborted => (false, true),
    };

    terminate(&mut child, pid, KILL_GRACE).await;
    finish_readers(readers).await;

    render(
        &take_output(&buffer),
        None,
        timed_out,
        aborted,
        arguments.timeout,
    )
}

/// Wait for the child to exit, the timeout to expire, or the caller to cancel.
async fn wait(
    child: &mut Child,
    timeout: Option<Duration>,
    cancel: Option<CancellationToken>,
) -> Outcome {
    let cancelled = async {
        match &cancel {
            Some(token) => token.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    let timed_out = async {
        match timeout {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending::<()>().await,
        }
    };

    tokio::select! {
        biased;
        () = cancelled => Outcome::Aborted,
        () = timed_out => Outcome::TimedOut,
        status = child.wait() => Outcome::Exited(status),
    }
}

/// `SIGTERM` the process group, then `SIGKILL` it when the grace period passes.
///
/// The group is always swept with `SIGKILL`, even when the direct child exits
/// within the grace period: a grandchild that ignores `SIGTERM` keeps its own
/// process group alive after the child is gone (spec section 8.3).
async fn terminate(child: &mut Child, pid: Option<u32>, grace: Duration) {
    signal(child, pid, Signal::Terminate);
    let exited = tokio::time::timeout(grace, child.wait()).await.is_ok();
    signal(child, pid, Signal::Kill);
    if !exited {
        let _ = child.wait().await;
    }
}

/// Signals sent to a terminated command.
#[derive(Debug, Clone, Copy)]
enum Signal {
    Terminate,
    Kill,
}

#[cfg(unix)]
fn signal(_child: &mut Child, pid: Option<u32>, signal: Signal) {
    let Some(pid) = pid else {
        return;
    };
    let signal = match signal {
        Signal::Terminate => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    // SAFETY: negative PID targets the child's own process group, which the
    // command created with `process_group(0)` before exec.
    unsafe {
        libc::kill(-(pid as i32), signal);
    }
}

#[cfg(not(unix))]
fn signal(child: &mut Child, _pid: Option<u32>, _signal: Signal) {
    let _ = child.start_kill();
}

/// Read one stream to EOF, appending every chunk to the shared buffer.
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

/// Wait briefly for the reader tasks, aborting them if a pipe stays open.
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

/// Build the tool result from the merged output and how the command ended.
fn render(
    bytes: &[u8],
    status: Option<ExitStatus>,
    timed_out: bool,
    aborted: bool,
    timeout: Option<f64>,
) -> ToolOutput {
    let text = String::from_utf8_lossy(bytes);
    let tail = truncate_tail(&text, DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);

    let mut sections = Vec::new();
    if !tail.content.is_empty() {
        sections.push(tail.content.clone());
    }
    if tail.truncated() {
        sections.push(truncation_notice(&tail, bytes));
    }

    let mut is_error = false;
    if aborted {
        is_error = true;
        sections.push("Command aborted".to_string());
    } else if timed_out {
        is_error = true;
        sections.push(format!(
            "Command timed out after {} seconds",
            timeout.map_or_else(String::new, |seconds| seconds.to_string())
        ));
    } else if let Some(status) = status {
        match status.code() {
            Some(0) => {}
            Some(code) => {
                is_error = true;
                sections.push(format!("Command exited with code {code}"));
            }
            None => {
                is_error = true;
                sections.push("Command terminated by a signal".to_string());
            }
        }
    }

    ToolOutput {
        content: sections.join("\n"),
        is_error,
        details: None,
    }
}

/// The `[Showing lines A-B of N. Full output: ...]` marker, saving the log the
/// first time it is needed.
fn truncation_notice(tail: &super::truncate::TailTruncation, bytes: &[u8]) -> String {
    let last = tail.start_line + tail.line_count.saturating_sub(1);
    let shown = format!(
        "[Showing lines {}-{} of {}.",
        tail.start_line, last, tail.total_lines
    );
    match save_log(bytes) {
        Ok(path) => format!("{shown} Full output: {}]", path.display()),
        Err(_) => format!("{shown}]"),
    }
}

/// Write the complete, untruncated output to `<tmp>/picro-bash-<id>.log`.
fn save_log(bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;

    let prefix = format!("picro-bash-{}-", std::process::id());
    let mut file = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".log")
        .tempfile_in(std::env::temp_dir())?;
    file.write_all(bytes)?;
    file.flush()?;
    let (_, path) = file.keep().map_err(|err| err.error)?;
    Ok(path)
}

/// Join `shellCommandPrefix` and the command with a newline (spec section 8.3).
fn compose_command(prefix: Option<&str>, command: &str) -> String {
    match prefix {
        Some(prefix) if !prefix.trim().is_empty() => {
            format!("{}\n{command}", prefix.trim_end())
        }
        _ => command.to_string(),
    }
}

/// The `PI_*` variables injected into every command (spec section 5.7).
fn environment(context: &ToolContext) -> Vec<(String, String)> {
    let mut environment = vec![
        ("AI_AGENT".to_string(), "picro".to_string()),
        ("PI_CODING_AGENT".to_string(), "true".to_string()),
    ];

    if let Some(provider) = &context.provider {
        environment.push(("PI_PROVIDER".to_string(), provider.clone()));
    }
    if let Some(model) = &context.model {
        environment.push(("PI_MODEL".to_string(), model.clone()));
    }
    if let Some(thinking) = context.thinking {
        environment.push((
            "PI_REASONING_LEVEL".to_string(),
            thinking.as_str().to_string(),
        ));
    }
    if let Some(session_id) = &context.session_id {
        environment.push(("PI_SESSION_ID".to_string(), session_id.clone()));
    }
    if let Some(session_file) = &context.session_file {
        environment.push((
            "PI_SESSION_FILE".to_string(),
            session_file.display().to_string(),
        ));
    }

    environment
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::model::ThinkingLevel;

    fn context(dir: &tempfile::TempDir) -> ToolContext {
        ToolContext::new(dir.path())
    }

    async fn bash(context: &ToolContext, command: &str) -> ToolOutput {
        run(
            context,
            BashArguments {
                command: command.to_string(),
                timeout: None,
            },
        )
        .await
    }

    async fn bash_with_timeout(context: &ToolContext, command: &str, timeout: f64) -> ToolOutput {
        run(
            context,
            BashArguments {
                command: command.to_string(),
                timeout: Some(timeout),
            },
        )
        .await
    }

    fn full_output_path(content: &str) -> PathBuf {
        let after = content
            .split_once("Full output: ")
            .expect("truncated output names the log file")
            .1;
        PathBuf::from(after.split(']').next().expect("marker is closed"))
    }

    #[tokio::test]
    async fn returns_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let output = bash(&context(&dir), "echo hello").await;
        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, "hello");
    }

    #[tokio::test]
    async fn returns_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let output = bash(&context(&dir), "echo oops >&2").await;
        assert!(!output.is_error);
        assert_eq!(output.content, "oops");
    }

    #[tokio::test]
    async fn merges_stdout_and_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let output = bash(&context(&dir), "echo first; echo second >&2; echo third").await;
        assert!(!output.is_error);
        assert!(output.content.contains("first"));
        assert!(output.content.contains("second"));
        assert!(output.content.contains("third"));
    }

    #[tokio::test]
    async fn runs_in_the_context_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("note.txt"), "here").unwrap();

        let output = bash(&context(&dir), "cat note.txt").await;
        assert!(!output.is_error);
        assert_eq!(output.content, "here");
    }

    #[tokio::test]
    async fn a_missing_working_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let context = ToolContext::new(dir.path().join("gone"));

        let output = bash(&context, "echo hello").await;
        assert!(output.is_error);
        assert!(output.content.contains("Working directory does not exist"));
    }

    #[tokio::test]
    async fn a_non_zero_exit_code_is_an_error_with_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let output = bash(&context(&dir), "echo failing; exit 3").await;

        assert!(output.is_error);
        assert!(output.content.starts_with("failing"));
        assert!(output.content.ends_with("Command exited with code 3"));
    }

    #[tokio::test]
    async fn a_timeout_terminates_the_command_and_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();

        let output = bash_with_timeout(&context(&dir), "sleep 30", 0.2).await;

        assert!(output.is_error);
        assert!(output.content.contains("timed out"));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the command was not terminated promptly"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_terminates_the_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(&dir);

        let output = bash_with_timeout(
            &context,
            "sh -c 'sleep 30 & echo $! > child.pid; wait'",
            0.2,
        )
        .await;
        assert!(output.is_error);
        assert!(output.content.contains("timed out"));

        // The background grandchild received the group signal as well, so it is
        // gone once the tool returns.
        let check = bash(&context, "kill -0 \"$(cat child.pid)\"").await;
        assert!(
            check.is_error,
            "the background child survived: {}",
            check.content
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_kills_a_grandchild_that_ignores_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(&dir);

        // The direct child dies on `SIGTERM`, but the backgrounded subshell
        // ignores it, so only an unconditional `SIGKILL` of the process group
        // removes the grandchild.
        let output = bash_with_timeout(
            &context,
            "(trap '' TERM; sleep 30) & echo $! > child.pid; sleep 30",
            0.5,
        )
        .await;
        assert!(output.is_error);
        assert!(output.content.contains("timed out"), "{}", output.content);

        let pid = fs::read_to_string(dir.path().join("child.pid")).unwrap();
        let pid = pid.trim().to_string();
        assert!(!pid.is_empty());

        // `kill -0` succeeds on a zombie, and the grandchild stays one until its
        // new parent (init or a subreaper) reaps it. Poll instead of racing the
        // reap, which is slow enough under load to fail an immediate check.
        for _ in 0..200 {
            let check = bash(&context, &format!("kill -0 {pid}")).await;
            if check.is_error {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("the SIGTERM-ignoring grandchild survived after 5s: {pid}");
    }

    #[tokio::test]
    async fn a_cancelled_command_is_aborted() {
        let dir = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        let context = context(&dir).with_cancel(token.clone());

        let cancel = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            token.cancel();
        });

        let output = bash(&context, "sleep 30").await;
        cancel.await.unwrap();

        assert!(output.is_error);
        assert!(output.content.contains("Command aborted"));
    }

    #[tokio::test]
    async fn an_already_cancelled_token_aborts_before_the_command_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        token.cancel();
        let context = context(&dir).with_cancel(token);

        let output = bash(&context, "sleep 30").await;
        assert!(output.is_error);
        assert!(output.content.contains("Command aborted"));
    }

    #[tokio::test]
    async fn the_configured_shell_path_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("fake-shell");
        fs::write(
            &shell,
            "#!/bin/sh\nprintf 'shell=%s\\n' \"$0\"\nfor arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n",
        )
        .unwrap();
        make_executable(&shell);

        let context =
            context(&dir).with_shell(ShellSettings::new(Some(shell.display().to_string()), None));
        let output = bash(&context, "echo body").await;

        assert!(!output.is_error, "{}", output.content);
        assert!(
            output
                .content
                .contains(&format!("shell={}", shell.display()))
        );
        assert!(output.content.contains("arg=-c"));
        assert!(output.content.contains("arg=echo body"));
    }

    #[tokio::test]
    async fn the_shell_command_prefix_runs_before_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let context =
            context(&dir).with_shell(ShellSettings::new(None, Some("echo prefix".to_string())));

        let output = bash(&context, "echo body").await;
        assert!(!output.is_error);
        assert_eq!(output.content, "prefix\nbody");
    }

    #[test]
    fn the_shell_resolution_prefers_the_configured_path() {
        assert_eq!(
            resolve_shell(Some("/bin/sh"), Some("/bin/dash")),
            PathBuf::from("/bin/sh")
        );
    }

    #[test]
    fn the_shell_resolution_falls_back_to_the_environment() {
        assert_eq!(
            resolve_shell(None, Some("/bin/dash")),
            PathBuf::from("/bin/dash")
        );
        // Blank settings are ignored rather than used as a program name.
        assert_eq!(
            resolve_shell(Some("  "), Some("/bin/dash")),
            PathBuf::from("/bin/dash")
        );
    }

    #[test]
    fn the_shell_resolution_falls_back_to_bash_then_sh() {
        let shell = resolve_shell(None, None);
        let bash = std::path::Path::new("/bin/bash");
        if bash.exists() {
            assert_eq!(shell, bash);
        } else {
            assert_eq!(shell, PathBuf::from("/bin/sh"));
        }
    }

    #[tokio::test]
    async fn output_is_truncated_to_the_last_lines_with_the_full_log_path() {
        let dir = tempfile::tempdir().unwrap();
        let output = bash(&context(&dir), "seq 1 2500").await;

        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.starts_with("501\n502\n"));
        assert!(
            output
                .content
                .contains("[Showing lines 501-2500 of 2500. Full output: ")
        );
        assert!(!output.content.contains("500\n501"));

        let path = full_output_path(&output.content);
        let log = fs::read_to_string(&path).unwrap();
        assert!(log.starts_with("1\n2\n3\n"));
        assert!(log.trim_end().ends_with("2500"));
        fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn output_is_truncated_at_fifty_kilobytes() {
        let dir = tempfile::tempdir().unwrap();
        // 100 lines of 1KB: the byte limit wins before the line limit.
        let line = "x".repeat(1024);
        let text = (1..=100)
            .map(|index| format!("{line}{index:04}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(dir.path().join("big.txt"), text).unwrap();

        let output = bash(&context(&dir), "cat big.txt").await;

        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.len() < DEFAULT_MAX_BYTES + 200);
        assert!(output.content.contains("[Showing lines 52-100 of 100."));

        let path = full_output_path(&output.content);
        fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn pi_environment_variables_are_injected() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(&dir)
            .with_model("openai", "gpt-5.1", ThinkingLevel::High)
            .with_session("session-1", Some(PathBuf::from("/tmp/session.jsonl")));

        let output = bash(
            &context,
            "printf '%s\\n' \"$AI_AGENT|$PI_CODING_AGENT|$PI_PROVIDER|$PI_MODEL|$PI_REASONING_LEVEL|$PI_SESSION_ID|$PI_SESSION_FILE\"",
        )
        .await;

        assert!(!output.is_error, "{}", output.content);
        assert_eq!(
            output.content,
            "picro|true|openai|gpt-5.1|high|session-1|/tmp/session.jsonl"
        );
    }

    #[tokio::test]
    async fn session_variables_are_omitted_without_a_session() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(&dir).with_model("openai", "gpt-5.1", ThinkingLevel::Medium);

        let output = bash(
            &context,
            "printf '%s|%s|%s\\n' \"$PI_PROVIDER\" \"$PI_MODEL\" \"$PI_REASONING_LEVEL\"; printf 'session=[%s][%s]\\n' \"$PI_SESSION_ID\" \"$PI_SESSION_FILE\"",
        )
        .await;

        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, "openai|gpt-5.1|medium\nsession=[][]");
    }

    #[tokio::test]
    async fn invalid_arguments_become_an_error_result() {
        let dir = tempfile::tempdir().unwrap();
        let tool = BashTool;
        let output = tool.execute(context(&dir), json!({})).await;
        assert!(output.is_error);
        assert!(output.content.contains("Invalid arguments for tool bash"));

        let output = tool
            .execute(context(&dir), json!({ "command": "true", "timeout": -1 }))
            .await;
        assert!(output.is_error);
        assert!(output.content.contains("positive number of seconds"));
    }

    #[tokio::test]
    async fn the_declaration_matches_the_spec_schema() {
        let tool = BashTool;
        assert_eq!(tool.name(), "bash");
        assert_eq!(tool.summary(), BASH_SUMMARY);
        assert_eq!(tool.description(), BASH_DESCRIPTION);
        let parameters = tool.parameters();
        assert_eq!(parameters["required"], json!(["command"]));
        assert_eq!(parameters["properties"]["timeout"]["type"], "number");
    }

    #[cfg(unix)]
    fn make_executable(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    #[cfg(not(unix))]
    fn make_executable(_path: &std::path::Path) {}
}
