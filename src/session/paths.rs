//! Session directory resolution and file naming (spec sections 5.1, 5.7, 10.1).

use std::path::{Path, PathBuf};

/// Environment variable that overrides the session directory.
pub const SESSION_DIR_ENV: &str = "PI_CODING_AGENT_SESSION_DIR";

/// Name of the directory that holds every project's sessions.
pub const SESSIONS_DIR_NAME: &str = "sessions";

/// Encode a working directory into pi's session directory name.
///
/// One leading `/` or `\` is dropped, every `/`, `\`, and `:` becomes `-`, and
/// the result is wrapped in `--`: `/home/u/proj` becomes `--home-u-proj--`.
pub fn encode_session_cwd(cwd: &Path) -> String {
    let text = cwd.to_string_lossy();
    let trimmed = text
        .strip_prefix('/')
        .or_else(|| text.strip_prefix('\\'))
        .unwrap_or(&text);
    let encoded = trimmed.replace(['/', '\\', ':'], "-");
    format!("--{encoded}--")
}

/// `<agent-dir>/sessions/<encoded-cwd>`
pub fn default_session_dir(agent_dir: &Path, cwd: &Path) -> PathBuf {
    agent_dir
        .join(SESSIONS_DIR_NAME)
        .join(encode_session_cwd(cwd))
}

/// Resolve the session directory with pi's precedence.
///
/// `--session-dir` > `PI_CODING_AGENT_SESSION_DIR` > `settings.sessionDir` >
/// the default under the agent directory. An explicit directory is used as-is
/// (it is not encoded with the cwd); relative paths resolve against the cwd.
pub fn resolve_session_dir_with(
    cli: Option<&Path>,
    env: Option<&Path>,
    settings: Option<&Path>,
    agent_dir: &Path,
    cwd: &Path,
) -> PathBuf {
    for candidate in [cli, env, settings].into_iter().flatten() {
        if !candidate.as_os_str().is_empty() {
            return resolve_against(candidate, cwd);
        }
    }
    resolve_against(&default_session_dir(agent_dir, cwd), cwd)
}

/// Resolve a possibly relative path against `cwd`.
pub fn resolve_against(path: &Path, cwd: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

/// `<timestamp>_<session-id>.jsonl`, with `:` and `.` in the timestamp
/// replaced by `-`.
pub fn session_file_name(timestamp: &str, id: &str) -> String {
    format!("{}_{}.jsonl", timestamp.replace([':', '.'], "-"), id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cwd_encoding_matches_the_spec_examples() {
        assert_eq!(
            encode_session_cwd(Path::new("/home/u/proj")),
            "--home-u-proj--"
        );
        assert_eq!(encode_session_cwd(Path::new("/")), "----");
        assert_eq!(
            encode_session_cwd(Path::new("C:\\Users\\u\\proj")),
            "--C--Users-u-proj--"
        );
        assert_eq!(encode_session_cwd(Path::new("/a/b:c")), "--a-b-c--");
    }

    #[test]
    fn default_directory_sits_under_the_agent_directory() {
        assert_eq!(
            default_session_dir(Path::new("/agent"), Path::new("/home/u/proj")),
            PathBuf::from("/agent/sessions/--home-u-proj--")
        );
    }

    #[test]
    fn cli_session_dir_wins_over_env_settings_and_default() {
        let dir = resolve_session_dir_with(
            Some(Path::new("/cli/sessions")),
            Some(Path::new("/env/sessions")),
            Some(Path::new("/settings/sessions")),
            Path::new("/agent"),
            Path::new("/home/u/proj"),
        );
        assert_eq!(dir, PathBuf::from("/cli/sessions"));
    }

    #[test]
    fn env_wins_over_settings_and_default() {
        let dir = resolve_session_dir_with(
            None,
            Some(Path::new("/env/sessions")),
            Some(Path::new("/settings/sessions")),
            Path::new("/agent"),
            Path::new("/home/u/proj"),
        );
        assert_eq!(dir, PathBuf::from("/env/sessions"));
    }

    #[test]
    fn settings_win_over_the_default() {
        let dir = resolve_session_dir_with(
            None,
            None,
            Some(Path::new("/settings/sessions")),
            Path::new("/agent"),
            Path::new("/home/u/proj"),
        );
        assert_eq!(dir, PathBuf::from("/settings/sessions"));
    }

    #[test]
    fn empty_overrides_are_ignored() {
        let dir = resolve_session_dir_with(
            Some(Path::new("")),
            Some(Path::new("")),
            Some(Path::new("")),
            Path::new("/agent"),
            Path::new("/home/u/proj"),
        );
        assert_eq!(dir, PathBuf::from("/agent/sessions/--home-u-proj--"));
    }

    #[test]
    fn relative_overrides_resolve_against_the_cwd() {
        let dir = resolve_session_dir_with(
            Some(Path::new("sessions")),
            None,
            None,
            Path::new("/agent"),
            Path::new("/home/u/proj"),
        );
        assert_eq!(dir, PathBuf::from("/home/u/proj/sessions"));
    }

    #[test]
    fn file_names_replace_the_iso_separators() {
        assert_eq!(
            session_file_name("2026-01-01T00:00:00.000Z", "abc"),
            "2026-01-01T00-00-00-000Z_abc.jsonl"
        );
    }
}
