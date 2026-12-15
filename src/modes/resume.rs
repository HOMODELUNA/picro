//! The `To resume this session:` hint printed when the interactive UI exits.
//!
//! pi prints a copy-pasteable resume command after a normal interactive quit
//! (`@earendil-works/pi-coding-agent`'s `formatResumeCommand`). picro mirrors
//! the same guards: the hint appears only when stdout is a terminal, the
//! session was persisted, and its file exists on disk. It is printed *after*
//! the TUI restored the terminal, so the line stays in the scrollback instead
//! of disappearing with the alternate screen.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::session;

use super::setup::PreparedBase;

/// Everything needed to rebuild the resume command after the UI exits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeHint {
    id: String,
    /// Some only when the run used a non-default session directory.
    session_dir: Option<PathBuf>,
    /// Session file; `None` for an in-memory (`--no-session`) run.
    file: Option<PathBuf>,
}

impl ResumeHint {
    /// Capture the hint from a prepared run before the UI consumes it.
    pub fn capture(base: &PreparedBase) -> Self {
        let default_dir = session::default_session_dir(&base.agent_dir, &base.context.cwd);
        Self {
            id: base.session.id().to_string(),
            session_dir: (base.session_dir != default_dir).then(|| base.session_dir.clone()),
            file: base.session.file().map(Path::to_path_buf),
        }
    }

    /// The resume command, or `None` when the session cannot be resumed.
    pub fn command(&self) -> Option<String> {
        let file = self.file.as_ref()?;
        if !file.exists() {
            return None;
        }
        let mut parts = vec!["picro".to_string()];
        if let Some(dir) = &self.session_dir {
            parts.push("--session-dir".to_string());
            parts.push(quote_if_needed(&dir.to_string_lossy()));
        }
        parts.push("--session".to_string());
        parts.push(self.id.clone());
        Some(parts.join(" "))
    }

    /// The full line, label included, without any color escapes.
    pub fn line(&self) -> Option<String> {
        self.command()
            .map(|command| format!("To resume this session: {command}"))
    }

    /// Write the hint to stdout when the terminal can show it.
    ///
    /// Called only on a normal interactive exit: an aborted turn (SIGINT) keeps
    /// the error path silent, matching pi.
    pub fn print(&self) {
        if !std::io::stdout().is_terminal() {
            return;
        }
        let Some(command) = self.command() else {
            return;
        };
        let label = "To resume this session:";
        let text = if dim_allowed() {
            format!("\x1b[2m{label}\x1b[0m {command}\n")
        } else {
            format!("{label} {command}\n")
        };
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
    }

    #[cfg(test)]
    fn new(id: &str, session_dir: Option<PathBuf>, file: Option<PathBuf>) -> Self {
        Self {
            id: id.to_string(),
            session_dir,
            file,
        }
    }
}

/// `NO_COLOR` disables the dim label, like every other color in picro.
fn dim_allowed() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
}

/// Quote one shell argument the way pi does.
///
/// Values made only of shell-safe characters pass through untouched; anything
/// else is single-quoted with `'\''` for embedded quotes, so the printed
/// command can be pasted back into a shell unchanged.
fn quote_if_needed(value: &str) -> String {
    let safe = !value.is_empty()
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || matches!(
                    character,
                    '_' | '-' | '.' | '/' | '~' | ':' | '@' | '+' | ','
                )
        });
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(session_dir: Option<PathBuf>, file: Option<PathBuf>) -> ResumeHint {
        ResumeHint::new("01a2791f-004e-7335-8d85-2f0fc5eb4393", session_dir, file)
    }

    fn existing_file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(&path, "{}\n").unwrap();
        (dir, path)
    }

    #[test]
    fn the_default_session_dir_is_left_out_of_the_command() {
        let (_dir, file) = existing_file();
        let hint = sample(None, Some(file));

        assert_eq!(
            hint.command().as_deref(),
            Some("picro --session 01a2791f-004e-7335-8d85-2f0fc5eb4393")
        );
        assert_eq!(
            hint.line().as_deref(),
            Some("To resume this session: picro --session 01a2791f-004e-7335-8d85-2f0fc5eb4393")
        );
    }

    #[test]
    fn a_custom_session_dir_is_quoted_and_placed_before_the_session() {
        let (_dir, file) = existing_file();
        let hint = sample(Some(PathBuf::from("/tmp/my sessions")), Some(file));

        assert_eq!(
            hint.command().as_deref(),
            Some(
                "picro --session-dir '/tmp/my sessions' --session 01a2791f-004e-7335-8d85-2f0fc5eb4393"
            )
        );

        let (_dir, file) = existing_file();
        let hint = sample(Some(PathBuf::from("/tmp/it's here")), Some(file));
        assert_eq!(
            hint.command().as_deref(),
            Some(
                "picro --session-dir '/tmp/it'\\''s here' --session 01a2791f-004e-7335-8d85-2f0fc5eb4393"
            )
        );
    }

    #[test]
    fn shell_safe_values_are_not_quoted() {
        for value in ["/tmp/sessions", "a-b_c.d/e~f:g@h", "01a2791f-004e"] {
            assert_eq!(quote_if_needed(value), value);
        }
        assert_eq!(quote_if_needed(""), "''");
        assert_eq!(quote_if_needed("a b"), "'a b'");
    }

    #[test]
    fn an_ephemeral_or_missing_session_prints_nothing() {
        // `--no-session` keeps the session in memory, so there is no file.
        assert_eq!(sample(None, None).command(), None);
        assert_eq!(sample(None, None).line(), None);

        // A file entry whose file disappeared must not be suggested either.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone.jsonl");
        assert_eq!(sample(None, Some(missing)).command(), None);
    }
}
