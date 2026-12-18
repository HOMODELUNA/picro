//! Project directories and trust.
//!
//! A session is bound to a working directory when it starts, and that directory
//! decides which project settings, skills, prompt templates and `AGENTS.md` the
//! session loads. Trust is the gate: a folder that holds such resources is not
//! read until somebody says so, and the decision is recorded in `trust.json`.
//!
//! Nothing here trusts a folder implicitly. `GET` reports what a folder would
//! need; only a `POST` records a decision, and the page has to send one.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::config::settings::DefaultProjectTrust;
use crate::config::trust::{self, TrustStore};

/// What a folder needs before a session may load its resources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustStatus {
    /// The folder holds `.pi/` or `.agents/` resources, so trust is asked for.
    pub requires_trust: bool,
    /// The resolved decision a session started here would use.
    pub trusted: bool,
    /// The decision recorded for this folder or an ancestor, if any.
    pub decision: Option<bool>,
    /// The folder that decision is recorded for.
    pub decision_path: Option<PathBuf>,
    /// The decision comes from an ancestor, so every folder below shares it.
    pub inherited: bool,
}

impl TrustStatus {
    /// The pi-web `ProjectTrustStatus` shape.
    pub fn to_json(&self) -> Value {
        json!({
            "requiresTrust": self.requires_trust,
            "trusted": self.trusted,
            "decision": self.decision,
            "decisionPath": self.decision_path.as_ref().map(|path| path.display().to_string()),
            "inherited": self.inherited,
        })
    }
}

/// A working directory a session could be created in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directory {
    /// The folder as given, so an error can quote what was typed.
    pub requested: String,
    /// The folder that exists, or an empty path when it does not.
    pub resolved: PathBuf,
}

/// What can be wrong with a candidate directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejected {
    /// Nothing is there.
    Missing,
    /// Something is there but it is not a folder.
    NotADirectory,
    /// The folder exists but cannot be entered.
    Unreadable(String),
    /// The request named no path at all.
    Empty,
}

impl Rejected {
    /// The message the page shows, naming the folder that failed.
    pub fn message(&self, requested: &str) -> String {
        match self {
            Self::Missing => format!("working directory does not exist: {requested}"),
            Self::NotADirectory => format!("not a directory: {requested}"),
            Self::Unreadable(reason) => format!("cannot read directory {requested}: {reason}"),
            Self::Empty => "a working directory is required".to_string(),
        }
    }

    /// pi-web's `code` for a missing folder, which tells the page to drop it.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing | Self::NotADirectory => "cwd_missing",
            Self::Unreadable(_) | Self::Empty => "cwd_invalid",
        }
    }
}

/// Check a candidate directory.
///
/// A relative path is resolved against `base` rather than refused: the page shows
/// a text field, and a user typing `src` in a project means that project. The
/// answer keeps the folder as given so an error quotes it back.
pub fn check(requested: &str, base: &Path) -> Result<Directory, Rejected> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return Err(Rejected::Empty);
    }
    let path = expand(trimmed, base);
    let metadata = std::fs::metadata(&path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => Rejected::Missing,
        _ => Rejected::Unreadable(err.to_string()),
    })?;
    if !metadata.is_dir() {
        return Err(Rejected::NotADirectory);
    }
    // `metadata` can succeed on a folder the process may not list (a directory
    // with no read bit), so entering it is checked separately.
    if let Err(err) = std::fs::read_dir(&path) {
        return Err(Rejected::Unreadable(err.to_string()));
    }
    Ok(Directory {
        requested: trimmed.to_string(),
        resolved: path,
    })
}

/// Resolve a user-typed path: `~`, `~/x`, or a path relative to `base`.
fn expand(requested: &str, base: &Path) -> PathBuf {
    if requested == "~" {
        return dirs::home_dir().unwrap_or_else(|| base.to_path_buf());
    }
    if let Some(rest) = requested.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    let path = Path::new(requested);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// Read the trust status of a folder.
pub fn status(agent_dir: &Path, cwd: &Path, default: DefaultProjectTrust) -> TrustStatus {
    let store = TrustStore::new(agent_dir);
    let requires_trust = trust::has_trust_requiring_resources(cwd);

    // The nearest recorded decision, which may belong to an ancestor.
    let (decision, decision_path, inherited) = match store.get(cwd) {
        Ok(Some(entry)) => {
            let recorded = entry.path.clone();
            let inherited = recorded != canonical(cwd);
            (Some(entry.decision), Some(recorded), inherited)
        }
        _ => (None, None, false),
    };

    // The decision a session would actually use, resolved the way the session
    // does it, so the page reports the same answer the next session will get.
    let trusted = trust::resolve(
        cwd,
        &store,
        None,
        default,
        trust::TrustContext::NON_INTERACTIVE,
    )
    .unwrap_or_else(|_| decision.unwrap_or(false));

    TrustStatus {
        requires_trust,
        trusted,
        decision,
        decision_path,
        inherited,
    }
}

/// Record a decision for `cwd`.
///
/// A folder whose resources need no trust is refused: recording a decision for it
/// would suggest the answer mattered, and the page must not offer to trust
/// something that is already loaded.
pub fn set_trusted(agent_dir: &Path, cwd: &Path, trusted: bool) -> Result<TrustStatus, String> {
    if trusted && !trust::has_trust_requiring_resources(cwd) {
        return Err("this project has no resources that require trust".to_string());
    }
    let store = TrustStore::new(agent_dir);
    store
        .set(cwd, trusted)
        .map_err(|err| format!("cannot record the trust decision: {err}"))?;
    Ok(status(agent_dir, cwd, DefaultProjectTrust::Ask))
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The home directory, for the folder picker's starting point.
pub fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn project_with_resources() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".pi")).unwrap();
        std::fs::write(dir.path().join(".pi").join("settings.json"), "{}").unwrap();
        dir
    }

    #[test]
    fn an_existing_directory_is_accepted() {
        let dir = agent();
        let found = check(dir.path().to_str().unwrap(), Path::new("/")).unwrap();
        assert!(found.resolved.is_dir());
        assert_eq!(found.requested, dir.path().to_str().unwrap());
    }

    #[test]
    fn a_relative_path_resolves_against_the_base() {
        let base = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(base.path().join("src")).unwrap();
        let found = check("src", base.path()).unwrap();
        assert_eq!(found.resolved, base.path().join("src"));
    }

    #[test]
    fn a_tilde_path_reaches_the_home_directory() {
        let home = dirs::home_dir().expect("a home directory");
        let found = check("~", Path::new("/")).unwrap();
        assert_eq!(found.resolved, home);
    }

    #[test]
    fn a_missing_directory_is_reported_with_the_path_that_was_typed() {
        let base = tempfile::tempdir().unwrap();
        let error = check("gone", base.path()).unwrap_err();
        assert_eq!(error, Rejected::Missing);
        let message = error.message("gone");
        assert!(message.contains("gone"), "{message}");
        assert_eq!(error.code(), "cwd_missing");
    }

    #[test]
    fn a_file_is_not_a_directory() {
        let base = tempfile::tempdir().unwrap();
        std::fs::write(base.path().join("file.txt"), "x").unwrap();
        let error = check("file.txt", base.path()).unwrap_err();
        assert_eq!(error, Rejected::NotADirectory);
        assert!(error.message("file.txt").contains("not a directory"));
    }

    #[test]
    fn an_empty_request_is_refused() {
        let error = check("   ", Path::new("/")).unwrap_err();
        assert_eq!(error, Rejected::Empty);
        assert_eq!(error.code(), "cwd_invalid");
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_listed_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let locked = base.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        let error = check("locked", base.path()).unwrap_err();
        // Root can read anything, so only assert the classification for a
        // process the permission actually stops.
        if !matches!(error, Rejected::Unreadable(_)) {
            assert_eq!(error, Rejected::Missing, "unexpected: {error:?}");
        }

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_folder_without_resources_needs_no_trust() {
        let agent = agent();
        let plain = tempfile::tempdir().unwrap();
        let status = status(agent.path(), plain.path(), DefaultProjectTrust::Ask);
        assert!(!status.requires_trust);
        assert!(status.trusted, "nothing to protect means nothing to ask");
        assert_eq!(status.decision, None);
    }

    #[test]
    fn a_folder_with_resources_requires_trust_and_starts_untrusted() {
        let agent = agent();
        let project = project_with_resources();
        let status = status(agent.path(), project.path(), DefaultProjectTrust::Ask);
        assert!(status.requires_trust);
        assert!(!status.trusted, "an ask default can never trust silently");
        assert_eq!(status.decision, None);
    }

    #[test]
    fn recording_a_decision_changes_the_answer() {
        let agent = agent();
        let project = project_with_resources();

        let status = set_trusted(agent.path(), project.path(), true).unwrap();
        assert!(status.trusted);
        assert_eq!(status.decision, Some(true));

        let status = set_trusted(agent.path(), project.path(), false).unwrap();
        assert!(!status.trusted);
        assert_eq!(status.decision, Some(false));
    }

    #[test]
    fn a_recorded_decision_survives_a_fresh_read() {
        let agent = agent();
        let project = project_with_resources();
        set_trusted(agent.path(), project.path(), true).unwrap();

        let status = status(agent.path(), project.path(), DefaultProjectTrust::Ask);
        assert!(status.trusted);
        assert_eq!(status.decision, Some(true));
        assert!(!status.inherited, "the decision is for this folder");
    }

    #[test]
    fn trusting_a_folder_without_resources_is_refused() {
        let agent = agent();
        let plain = tempfile::tempdir().unwrap();
        let error = set_trusted(agent.path(), plain.path(), true).unwrap_err();
        assert!(error.contains("no resources"), "{error}");
    }

    #[test]
    fn a_decision_recorded_for_a_parent_is_inherited() {
        let agent = agent();
        let parent = project_with_resources();
        set_trusted(agent.path(), parent.path(), true).unwrap();

        let child = parent.path().join("sub");
        std::fs::create_dir(&child).unwrap();
        let status = status(agent.path(), &child, DefaultProjectTrust::Ask);
        assert!(status.trusted, "an ancestor's decision covers the child");
        assert_eq!(status.decision, Some(true));
        assert!(status.inherited, "the decision belongs to an ancestor");
    }

    #[test]
    fn the_ask_default_never_trusts_on_its_own() {
        let agent = agent();
        let project = project_with_resources();
        let status = status(agent.path(), project.path(), DefaultProjectTrust::Ask);
        assert!(!status.trusted, "the ask default must not trust silently");
    }

    #[test]
    fn the_never_default_refuses_and_always_accepts() {
        let agent = agent();
        let project = project_with_resources();
        assert!(!status(agent.path(), project.path(), DefaultProjectTrust::Never).trusted);
        assert!(status(agent.path(), project.path(), DefaultProjectTrust::Always).trusted);
    }

    #[test]
    fn the_json_shape_matches_pi_web() {
        let agent = agent();
        let project = project_with_resources();
        let json = status(agent.path(), project.path(), DefaultProjectTrust::Ask).to_json();
        assert_eq!(json["requiresTrust"], json!(true));
        assert_eq!(json["trusted"], json!(false));
        assert_eq!(json["decision"], Value::Null);
        assert_eq!(json["inherited"], json!(false));
    }
}
