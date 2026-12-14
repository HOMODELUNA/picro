//! Resolving `apiKey`/header values from `models.json` and `auth.json`
//! (spec sections 5.4 and 5.5).
//!
//! A value is one of:
//!
//! - a literal,
//! - `$NAME`, read from the environment,
//! - `!command`, run through `sh -c` with a hard timeout and a process-local
//!   result cache.
//!
//! Resolved values are secrets: they must never end up in an error message or
//! in a provider error body.

use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::AppError;

/// Hard timeout for `!command` values.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a timed-out child is polled before being killed.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Maximum number of bytes of command stderr quoted in an error message.
const MAX_STDERR_EXCERPT: usize = 200;

/// Read-only view of environment variables.
///
/// The indirection keeps credential resolution testable without mutating the
/// process environment.
pub trait Env: Send + Sync {
    fn var(&self, name: &str) -> Option<String>;
}

/// The real process environment.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// Environment built from an explicit map, for tests.
#[derive(Debug, Default, Clone)]
pub struct MapEnv {
    values: BTreeMap<String, String>,
}

impl MapEnv {
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.values.insert(name.into(), value.into());
    }

    pub fn from_pairs(
        pairs: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        let mut env = Self::default();
        for (name, value) in pairs {
            env.insert(name, value);
        }
        env
    }
}

impl Env for MapEnv {
    fn var(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }
}

/// Runs `!command` values, caching successful output for this process.
#[derive(Debug)]
pub struct CommandCache {
    timeout: Duration,
    cache: Mutex<BTreeMap<String, String>>,
}

impl Default for CommandCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandCache {
    /// A cache with the spec timeout (10 seconds).
    pub fn new() -> Self {
        Self::with_timeout(COMMAND_TIMEOUT)
    }

    /// A cache with an explicit timeout, for tests.
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            timeout,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    /// The process-wide cache used by normal runs.
    pub fn shared() -> &'static CommandCache {
        static SHARED: OnceLock<CommandCache> = OnceLock::new();
        SHARED.get_or_init(CommandCache::new)
    }

    /// Run `command` through `sh -c` and return trimmed stdout.
    ///
    /// The result is cached by command and extra environment, so a credential
    /// helper runs at most once per process on the success path. Failures are
    /// not cached.
    pub fn run(
        &self,
        command: &str,
        extra_env: &BTreeMap<String, String>,
    ) -> Result<String, AppError> {
        let key = cache_key(command, extra_env);
        if let Some(value) = self.lock().get(&key) {
            return Ok(value.clone());
        }

        let value = self.execute(command, extra_env)?;
        self.lock().insert(key, value.clone());
        Ok(value)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.cache.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn execute(
        &self,
        command: &str,
        extra_env: &BTreeMap<String, String>,
    ) -> Result<String, AppError> {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .envs(extra_env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| fail(command, format!("cannot start shell: {err}")))?;

        // Drain the pipes on helper threads so a chatty command cannot block.
        let stdout = child.stdout.take().map(read_all);
        let stderr = child.stderr.take().map(read_all);

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    // A grandchild may still hold the pipes open; the reader
                    // threads are detached so the timeout stays prompt.
                    drop(stdout);
                    drop(stderr);
                    return Err(fail(
                        command,
                        format!("timed out after {}s", self.timeout.as_secs_f64()),
                    ));
                }
                Ok(None) => thread::sleep(POLL_INTERVAL),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(stdout);
                    drop(stderr);
                    return Err(fail(command, format!("cannot wait for command: {err}")));
                }
            }
        };

        let stdout = join(stdout).unwrap_or_default();
        let stderr = join(stderr).unwrap_or_default();

        if !status.success() {
            let excerpt = excerpt(&stderr);
            let reason = match excerpt {
                Some(excerpt) => format!("exited with {status}: {excerpt}"),
                None => format!("exited with {status}"),
            };
            return Err(fail(command, reason));
        }

        let value = stdout.trim().to_string();
        if value.is_empty() {
            return Err(fail(command, "produced no output"));
        }
        Ok(value)
    }
}

type PipeReader = thread::JoinHandle<std::io::Result<Vec<u8>>>;

fn read_all(mut pipe: impl Read + Send + 'static) -> PipeReader {
    thread::spawn(move || {
        let mut buffer = Vec::new();
        pipe.read_to_end(&mut buffer)?;
        Ok(buffer)
    })
}

fn join(handle: Option<PipeReader>) -> Option<String> {
    let handle = handle?;
    match handle.join() {
        Ok(Ok(bytes)) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        _ => None,
    }
}

fn excerpt(stderr: &str) -> Option<String> {
    let text = stderr.trim();
    if text.is_empty() {
        return None;
    }
    let text = text.lines().next().unwrap_or(text).trim();
    let mut excerpt = text.chars().take(MAX_STDERR_EXCERPT).collect::<String>();
    if excerpt.chars().count() < text.chars().count() {
        excerpt.push('…');
    }
    Some(excerpt)
}

/// Cache identity for a command: the command text plus its extra environment.
fn cache_key(command: &str, extra_env: &BTreeMap<String, String>) -> String {
    let mut key = command.to_string();
    for (name, value) in extra_env {
        key.push('\u{0}');
        key.push_str(name);
        key.push('=');
        key.push_str(value);
    }
    key
}

fn fail(command: &str, reason: impl std::fmt::Display) -> AppError {
    AppError::config(format!("credential command '{command}' {reason}"))
}

/// Resolve one `apiKey`/header value.
///
/// Returns `Ok(None)` when the value is empty or names an unset/empty
/// environment variable; the caller then falls back to the next credential
/// source. Literals and command output are trimmed.
pub fn resolve_value(
    raw: &str,
    env: &dyn Env,
    commands: &CommandCache,
    extra_env: &BTreeMap<String, String>,
) -> Result<Option<String>, AppError> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }

    if let Some(name) = value.strip_prefix('$') {
        let name = name.trim();
        if name.is_empty() {
            return Ok(None);
        }
        return Ok(env
            .var(name)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()));
    }

    if let Some(command) = value.strip_prefix('!') {
        let command = command.trim();
        if command.is_empty() {
            return Err(AppError::config("credential command is empty"));
        }
        return commands.run(command, extra_env).map(Some);
    }

    Ok(Some(value.to_string()))
}

/// Resolve a map of `models.json` headers, skipping values that do not
/// resolve.
pub fn resolve_headers(
    headers: &BTreeMap<String, String>,
    env: &dyn Env,
    commands: &CommandCache,
) -> Result<BTreeMap<String, String>, AppError> {
    let none = BTreeMap::new();
    let mut resolved = BTreeMap::new();
    for (name, raw) in headers {
        if let Some(value) = resolve_value(raw, env, commands, &none)? {
            resolved.insert(name.clone(), value);
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn no_env() -> MapEnv {
        MapEnv::default()
    }

    #[test]
    fn literals_are_trimmed_and_empties_are_skipped() {
        let env = no_env();
        let cache = CommandCache::new();
        let none = BTreeMap::new();
        assert_eq!(
            resolve_value("  sk-literal \n", &env, &cache, &none).unwrap(),
            Some("sk-literal".to_string())
        );
        assert_eq!(resolve_value("   ", &env, &cache, &none).unwrap(), None);
        assert_eq!(resolve_value("$", &env, &cache, &none).unwrap(), None);
    }

    #[test]
    fn dollar_names_read_the_environment() {
        let env = MapEnv::from_pairs([("MY_KEY", "sk-from-env"), ("EMPTY", "")]);
        let cache = CommandCache::new();
        let none = BTreeMap::new();
        assert_eq!(
            resolve_value("$MY_KEY", &env, &cache, &none).unwrap(),
            Some("sk-from-env".to_string())
        );
        assert_eq!(resolve_value("$UNSET", &env, &cache, &none).unwrap(), None);
        assert_eq!(resolve_value("$EMPTY", &env, &cache, &none).unwrap(), None);
    }

    fn counter_command(dir: &Path) -> String {
        let file = dir.join("runs");
        format!(
            "printf 'run\\n' >> '{}'; printf '  sk-from-command  \\n'",
            file.display()
        )
    }

    #[test]
    fn commands_run_once_and_the_output_is_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = CommandCache::new();
        let command = counter_command(dir.path());
        let none = BTreeMap::new();

        for _ in 0..2 {
            assert_eq!(
                resolve_value(&format!("!{command}"), &no_env(), &cache, &none).unwrap(),
                Some("sk-from-command".to_string())
            );
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("runs")).unwrap(),
            "run\n"
        );
    }

    #[test]
    fn command_extra_environment_is_forwarded() {
        let cache = CommandCache::new();
        let extra = BTreeMap::from([("EXTRA".to_string(), "from-auth".to_string())]);
        assert_eq!(
            resolve_value("!printf '%s' \"$EXTRA\"", &no_env(), &cache, &extra).unwrap(),
            Some("from-auth".to_string())
        );
    }

    #[test]
    fn failing_commands_are_config_errors_and_are_not_cached() {
        let cache = CommandCache::new();
        let none = BTreeMap::new();
        let err = resolve_value("!echo boom >&2; exit 3", &no_env(), &cache, &none).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let message = err.to_string();
        assert!(message.contains("credential command"), "{message}");
        assert!(message.contains("boom"), "{message}");
        assert!(message.contains("exit"), "{message}");

        let err = resolve_value("!true", &no_env(), &cache, &none).unwrap_err();
        assert!(err.to_string().contains("produced no output"), "{err}");
    }

    #[test]
    fn commands_are_killed_after_the_timeout() {
        let cache = CommandCache::with_timeout(Duration::from_millis(50));
        let none = BTreeMap::new();
        let err = resolve_value("!sleep 5", &no_env(), &cache, &none).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("timed out"), "{message}");
    }

    #[test]
    fn command_failures_do_not_leak_stdout() {
        let cache = CommandCache::new();
        let extra = BTreeMap::from([("SECRET".to_string(), "sk-secret".to_string())]);
        let err = resolve_value(
            "!printf '%s' \"$SECRET\"; exit 1",
            &no_env(),
            &cache,
            &extra,
        )
        .unwrap_err()
        .to_string();
        assert!(!err.contains("sk-secret"), "{err}");
    }

    #[test]
    fn headers_skip_unresolved_values() {
        let env = MapEnv::from_pairs([("TOKEN", "abc")]);
        let cache = CommandCache::new();
        let headers = BTreeMap::from([
            ("X-Token".to_string(), "$TOKEN".to_string()),
            ("X-Missing".to_string(), "$UNSET".to_string()),
            ("X-Literal".to_string(), "literal".to_string()),
        ]);
        let resolved = resolve_headers(&headers, &env, &cache).unwrap();
        assert_eq!(
            resolved,
            BTreeMap::from([
                ("X-Token".to_string(), "abc".to_string()),
                ("X-Literal".to_string(), "literal".to_string()),
            ])
        );
    }
}
