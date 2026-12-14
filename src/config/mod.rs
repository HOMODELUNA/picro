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
/// Project-level settings (`.pi/settings.json`) are merged in only once project
/// trust lands; see spec section 5.2 and ticket 18.
pub fn load(
    cli_agent_dir: Option<&Path>,
    diagnostics: &mut Diagnostics,
) -> Result<Config, AppError> {
    let agent_dir = paths::resolve_agent_dir(cli_agent_dir)?;
    let settings = settings::load(&agent_dir, diagnostics)?;
    let registry = load_registry(&agent_dir, diagnostics)?;
    Ok(Config {
        agent_dir,
        settings,
        registry,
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
