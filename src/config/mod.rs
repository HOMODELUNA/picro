//! Configuration loading: agent directory, `settings.json`, and `models.json`.
//!
//! Loading is side-effect free apart from reading files; warnings are collected
//! in [`Diagnostics`] so callers can print them to stderr exactly once, even
//! when loading fails afterwards.

pub mod auth;
mod models_json;
pub mod paths;
pub mod secret;
pub mod settings;
pub mod trust;

use std::collections::HashSet;
use std::path::Path;

use crate::error::AppError;
use crate::model::registry::Registry;

pub use models_json::{load_registry, parse_registry};

/// Warning sink that emits each distinct message once per process run.
#[derive(Debug, Default)]
pub struct Diagnostics {
    seen: HashSet<String>,
    messages: Vec<String>,
}

impl Diagnostics {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a warning; repeated messages are dropped.
    pub fn warn_once(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.seen.insert(message.clone()) {
            self.messages.push(message);
        }
    }

    /// Recorded warnings, in first-seen order.
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Print recorded warnings to stderr.
    pub fn emit(&self) {
        for message in &self.messages {
            eprintln!("picro: warning: {message}");
        }
    }
}

/// Everything resolved before a run mode starts.
#[derive(Debug, Clone)]
pub struct Config {
    pub agent_dir: std::path::PathBuf,
    pub settings: settings::Settings,
    pub registry: Registry,
}

/// Load settings and models from the resolved agent directory.
///
/// Project-level settings (`.pi/settings.json`) are not loaded here; trusted
/// runs use [`load_with_project`] or [`load_for_run`].
pub fn load(
    cli_agent_dir: Option<&Path>,
    diagnostics: &mut Diagnostics,
) -> Result<Config, AppError> {
    let agent_dir = paths::resolve_agent_dir(cli_agent_dir)?;
    load_with_project(&agent_dir, None, diagnostics)
}

/// Load user settings and models, merging project settings when `project_dir`
/// is trusted (spec section 5.2).
pub fn load_with_project(
    agent_dir: &Path,
    project_dir: Option<&Path>,
    diagnostics: &mut Diagnostics,
) -> Result<Config, AppError> {
    let settings = settings::load_with_project(agent_dir, project_dir, diagnostics)?;
    let registry = load_registry(agent_dir, diagnostics)?;
    Ok(Config {
        agent_dir: agent_dir.to_path_buf(),
        settings,
        registry,
    })
}

/// Configuration plus the resolved project trust decision.
#[derive(Debug, Clone)]
pub struct RunConfig {
    pub config: Config,
    pub project_trusted: bool,
}

/// Resolve project trust, then load configuration accordingly.
///
/// Trust is resolved from the user-level `defaultProjectTrust` before any
/// project settings are merged, so an untrusted project contributes neither its
/// settings nor its resources.
pub fn load_for_run(
    cli_agent_dir: Option<&Path>,
    cwd: &Path,
    trust_override: Option<bool>,
    trust_context: trust::TrustContext,
    diagnostics: &mut Diagnostics,
) -> Result<RunConfig, AppError> {
    let agent_dir = paths::resolve_agent_dir(cli_agent_dir)?;
    let user_settings = settings::load(&agent_dir, diagnostics)?;
    let project_trusted = trust::resolve(
        cwd,
        &trust::TrustStore::new(&agent_dir),
        trust_override,
        user_settings.default_project_trust,
        trust_context,
    )?;
    let config = load_with_project(&agent_dir, project_trusted.then_some(cwd), diagnostics)?;
    Ok(RunConfig {
        config,
        project_trusted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings_are_deduplicated_in_order() {
        let mut diagnostics = Diagnostics::new();
        diagnostics.warn_once("first");
        diagnostics.warn_once("second");
        diagnostics.warn_once("first");
        assert_eq!(diagnostics.messages(), ["first", "second"]);
    }

    /// The config layer sits below the UI (spec section 14.1), so an enum the
    /// settings need (`ViewportMode`) must be defined here, not imported from
    /// `tui`.
    #[test]
    fn config_never_depends_on_the_tui_module() {
        // The needle is assembled at runtime so this test's own source does not
        // trip the check.
        let needle = ["crate", "::", "tui"].concat();
        for (name, source) in [
            ("settings.rs", include_str!("settings.rs")),
            ("mod.rs", include_str!("mod.rs")),
            ("trust.rs", include_str!("trust.rs")),
            ("auth.rs", include_str!("auth.rs")),
            ("models_json.rs", include_str!("models_json.rs")),
            ("paths.rs", include_str!("paths.rs")),
        ] {
            assert!(
                !source.contains(&needle),
                "config/{name} must not depend on the tui module"
            );
        }
    }

    #[test]
    fn missing_agent_directory_is_a_config_error_for_unreadable_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agent");
        std::fs::write(&file, "not a directory").unwrap();
        let mut diagnostics = Diagnostics::new();
        let err = load(Some(&file), &mut diagnostics).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }
}
