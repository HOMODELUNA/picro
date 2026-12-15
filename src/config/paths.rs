//! Agent and configuration directory resolution.

use std::path::{Path, PathBuf};

use crate::error::AppError;

/// Environment variable that overrides the agent directory.
pub const AGENT_DIR_ENV: &str = "PI_CODING_AGENT_DIR";

/// Resolve the agent directory: `--agent-dir` > `PI_CODING_AGENT_DIR` > `~/.pi/agent`.
pub fn resolve_agent_dir(cli: Option<&Path>) -> Result<PathBuf, AppError> {
    let env = std::env::var_os(AGENT_DIR_ENV).map(PathBuf::from);
    let home = dirs::home_dir();
    resolve_agent_dir_with(cli, env.as_deref(), home.as_deref())
}

/// Testable form of [`resolve_agent_dir`].
pub fn resolve_agent_dir_with(
    cli: Option<&Path>,
    env: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, AppError> {
    if let Some(dir) = cli {
        return Ok(dir.to_path_buf());
    }

    if let Some(dir) = env {
        if !dir.as_os_str().is_empty() {
            return Ok(dir.to_path_buf());
        }
    }

    if let Some(home) = home {
        return Ok(home.join(".pi").join("agent"));
    }

    Err(AppError::config(format!(
        "cannot determine the agent directory; pass --agent-dir or set {AGENT_DIR_ENV}"
    )))
}

/// `<agent-dir>/settings.json`
pub fn settings_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("settings.json")
}

/// `<agent-dir>/models.json`
pub fn models_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("models.json")
}

/// `<agent-dir>/auth.json`
pub fn auth_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("auth.json")
}

/// `<agent-dir>/trust.json`
pub fn trust_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("trust.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_flag_wins_over_environment_and_home() {
        let dir = resolve_agent_dir_with(
            Some(Path::new("/cli/agent")),
            Some(Path::new("/env/agent")),
            Some(Path::new("/home/user")),
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from("/cli/agent"));
    }

    #[test]
    fn environment_wins_over_home() {
        let dir = resolve_agent_dir_with(
            None,
            Some(Path::new("/env/agent")),
            Some(Path::new("/home/user")),
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from("/env/agent"));
    }

    #[test]
    fn empty_environment_value_falls_back_to_home() {
        let dir = resolve_agent_dir_with(None, Some(Path::new("")), Some(Path::new("/home/user")))
            .unwrap();
        assert_eq!(dir, PathBuf::from("/home/user/.pi/agent"));
    }

    #[test]
    fn defaults_to_dot_pi_agent_under_home() {
        let dir = resolve_agent_dir_with(None, None, Some(Path::new("/home/user"))).unwrap();
        assert_eq!(dir, PathBuf::from("/home/user/.pi/agent"));
    }

    #[test]
    fn reports_a_config_error_without_any_source() {
        let err = resolve_agent_dir_with(None, None, None).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("PI_CODING_AGENT_DIR"));
    }

    #[test]
    fn config_files_live_in_the_agent_directory() {
        let agent = Path::new("/agent");
        assert_eq!(settings_path(agent), PathBuf::from("/agent/settings.json"));
        assert_eq!(models_path(agent), PathBuf::from("/agent/models.json"));
        assert_eq!(auth_path(agent), PathBuf::from("/agent/auth.json"));
        assert_eq!(trust_path(agent), PathBuf::from("/agent/trust.json"));
    }
}
