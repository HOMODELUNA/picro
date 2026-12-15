//! Project trust decisions (spec section 5.6).
//!
//! `trust.json` lives in the agent directory and maps canonical project paths to
//! `true` (trusted) or `false` (not trusted). A decision applies to the project
//! itself and to descendants until another decision is found. Reads and writes
//! use a dedicated `<trust.json>.lock` file so they never contend with session
//! locks; writes replace the file atomically after preserving unrelated entries.
//!
//! Invalid trust files are configuration errors. They are never overwritten, so
//! a malformed file cannot silently discard the user's saved decisions.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use fs2::FileExt;
use serde_json::{Map, Value};

use crate::config::paths;
use crate::config::settings::DefaultProjectTrust;
use crate::error::AppError;

/// Prompt shown before the TUI starts in interactive mode.
pub const PROMPT: &str = "Trust project resources? [y/N]";

/// Project `.pi` entries that require a trust decision (spec section 5.6).
pub const PROTECTED_PROJECT_RESOURCES: [&str; 5] = [
    "settings.json",
    "SYSTEM.md",
    "APPEND_SYSTEM.md",
    "skills",
    "prompts",
];

const LOCK_ATTEMPTS: usize = 10;
const LOCK_DELAY: Duration = Duration::from_millis(20);

/// Where a trust prompt may come from.
///
/// Print and JSON mode always use [`TrustContext::NON_INTERACTIVE`]; unit tests
/// can inject the answer instead of reading the process terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustContext {
    /// Whether the `ask` fallback may prompt.
    pub interactive: bool,
    /// Injected answer; `None` reads a line from stdin.
    pub answer: Option<bool>,
}

impl TrustContext {
    /// No prompt; the `ask` fallback resolves to `never`.
    pub const NON_INTERACTIVE: Self = Self {
        interactive: false,
        answer: None,
    };

    /// Prompt on stdin before the TUI starts.
    pub const INTERACTIVE: Self = Self {
        interactive: true,
        answer: None,
    };

    /// Interactive, but answer without touching stdin (tests).
    pub fn with_answer(answer: bool) -> Self {
        Self {
            interactive: true,
            answer: Some(answer),
        }
    }
}

/// A saved trust decision and the path that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustEntry {
    pub path: PathBuf,
    pub decision: bool,
}

/// `--approve`/`--no-approve`; `--no-approve` wins when both are present.
pub fn cli_override(approve: bool, no_approve: bool) -> Option<bool> {
    if no_approve {
        Some(false)
    } else if approve {
        Some(true)
    } else {
        None
    }
}

/// Read and write `<agent-dir>/trust.json`.
#[derive(Debug, Clone)]
pub struct TrustStore {
    path: PathBuf,
}

impl TrustStore {
    pub fn new(agent_dir: &Path) -> Self {
        Self {
            path: paths::trust_path(agent_dir),
        }
    }

    /// Path of the trust file itself.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Nearest decision for `cwd`, or `None` when no ancestor is recorded.
    pub fn get(&self, cwd: &Path) -> Result<Option<TrustEntry>, AppError> {
        let lock = self.acquire()?;
        let data = self.read();
        let _ = FileExt::unlock(&lock);
        Ok(nearest_entry(&data?, cwd))
    }

    /// Save `decision` for the canonical form of `cwd`.
    pub fn set(&self, cwd: &Path, decision: bool) -> Result<(), AppError> {
        self.set_many(&[(cwd.to_path_buf(), Some(decision))])
    }

    /// Apply several updates in one locked read-modify-write.
    ///
    /// `None` removes every saved decision for that path. Unrelated entries are
    /// preserved and the file is written with sorted keys.
    pub fn set_many(&self, updates: &[(PathBuf, Option<bool>)]) -> Result<(), AppError> {
        let lock = self.acquire()?;
        let result = (|| {
            let mut data = self.read()?;
            for (path, decision) in updates {
                let key = normalize(path);
                remove_equal_keys(&mut data, &key);
                if let Some(decision) = decision {
                    data.insert(path_key(&key), Some(*decision));
                }
            }
            write(&self.path, &data)
        })();
        let _ = FileExt::unlock(&lock);
        result
    }

    fn lock_path(&self) -> PathBuf {
        let mut value = self.path.clone().into_os_string();
        value.push(".lock");
        PathBuf::from(value)
    }

    fn acquire(&self) -> Result<File, AppError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                AppError::runtime(format!(
                    "cannot create the agent directory {}: {err}",
                    parent.display()
                ))
            })?;
        }

        let lock_path = self.lock_path();
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|err| {
                AppError::runtime(format!(
                    "cannot open the trust lock {}: {err}",
                    lock_path.display()
                ))
            })?;

        for attempt in 1..=LOCK_ATTEMPTS {
            match lock.try_lock_exclusive() {
                Ok(()) => return Ok(lock),
                Err(err) if attempt == LOCK_ATTEMPTS => {
                    return Err(AppError::runtime(format!(
                        "cannot lock the trust store {}: {err}",
                        self.path.display()
                    )));
                }
                Err(_) => sleep(LOCK_DELAY),
            }
        }

        Err(AppError::runtime(format!(
            "cannot lock the trust store {}",
            self.path.display()
        )))
    }

    fn read(&self) -> Result<BTreeMap<String, Option<bool>>, AppError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(err) => {
                return Err(AppError::config(format!(
                    "failed to read trust store {}: {err}",
                    self.path.display()
                )));
            }
        };
        parse(&text).map_err(|message| {
            AppError::config(format!(
                "invalid trust store {}: {message}",
                self.path.display()
            ))
        })
    }
}

/// Parse a trust document: an object whose values are `true`, `false`, or `null`.
fn parse(text: &str) -> Result<BTreeMap<String, Option<bool>>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    let object = value
        .as_object()
        .ok_or_else(|| "expected an object".to_string())?;

    let mut data = BTreeMap::new();
    for (key, value) in object {
        let decision = match value {
            Value::Bool(decision) => Some(*decision),
            Value::Null => None,
            _ => {
                return Err(format!("value for {key:?} must be true, false, or null"));
            }
        };
        data.insert(key.clone(), decision);
    }
    Ok(data)
}

/// Serialize with sorted keys, two-space indentation, and a trailing newline.
fn render(data: &BTreeMap<String, Option<bool>>) -> String {
    let mut object = Map::new();
    for (key, decision) in data {
        object.insert(key.clone(), decision.map_or(Value::Null, Value::Bool));
    }
    format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(object)).unwrap_or_else(|_| "{}".to_string())
    )
}

fn write(path: &Path, data: &BTreeMap<String, Option<bool>>) -> Result<(), AppError> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory).map_err(|err| {
        AppError::runtime(format!(
            "cannot create the agent directory {}: {err}",
            directory.display()
        ))
    })?;

    let mut temp = tempfile::Builder::new()
        .prefix("trust.json.")
        .tempfile_in(directory)
        .map_err(|err| {
            AppError::runtime(format!(
                "cannot create a temporary trust file in {}: {err}",
                directory.display()
            ))
        })?;
    temp.write_all(render(data).as_bytes()).map_err(|err| {
        AppError::runtime(format!(
            "cannot write the trust store {}: {err}",
            path.display()
        ))
    })?;
    temp.as_file().sync_all().map_err(|err| {
        AppError::runtime(format!(
            "cannot write the trust store {}: {err}",
            path.display()
        ))
    })?;
    temp.persist(path).map_err(|err| {
        AppError::runtime(format!(
            "cannot replace the trust store {}: {}",
            path.display(),
            err.error
        ))
    })?;
    Ok(())
}

fn nearest_entry(data: &BTreeMap<String, Option<bool>>, cwd: &Path) -> Option<TrustEntry> {
    let cwd = normalize(cwd);
    for directory in cwd.ancestors() {
        if let Some((key, decision)) = entry_for(data, directory) {
            return Some(TrustEntry {
                path: PathBuf::from(key),
                decision,
            });
        }
    }
    None
}

fn entry_for<'a>(
    data: &'a BTreeMap<String, Option<bool>>,
    directory: &Path,
) -> Option<(&'a String, bool)> {
    data.iter().find_map(|(key, decision)| {
        let key_path = normalize(Path::new(key));
        if key_path == directory {
            decision.map(|decision| (key, decision))
        } else {
            None
        }
    })
}

fn remove_equal_keys(data: &mut BTreeMap<String, Option<bool>>, path: &Path) {
    let keys = data
        .keys()
        .filter(|key| normalize(Path::new(key)) == path)
        .cloned()
        .collect::<Vec<_>>();
    for key in keys {
        data.remove(&key);
    }
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Canonical absolute path; missing paths keep their resolved form.
fn normalize(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    fs::canonicalize(&absolute).unwrap_or(absolute)
}

/// Whether the project has resources that require a trust decision.
///
/// `.agents/skills` in the cwd or an ancestor counts, except the user-level
/// `~/.agents/skills` directory, which is always trusted. `AGENTS.md` and
/// `CLAUDE.md` are intentionally not in this list.
pub fn has_trust_requiring_resources(cwd: &Path) -> bool {
    has_trust_requiring_resources_with_home(cwd, dirs::home_dir().as_deref())
}

/// Testable form of [`has_trust_requiring_resources`].
pub fn has_trust_requiring_resources_with_home(cwd: &Path, home: Option<&Path>) -> bool {
    let cwd = normalize(cwd);
    let config_dir = cwd.join(".pi");
    if PROTECTED_PROJECT_RESOURCES
        .iter()
        .any(|entry| config_dir.join(entry).exists())
    {
        return true;
    }

    let user_agents_skills = home.map(|home| normalize(&home.join(".agents").join("skills")));
    for directory in cwd.ancestors() {
        let agents_skills = normalize(&directory.join(".agents").join("skills"));
        if user_agents_skills.as_deref() != Some(&agents_skills) && agents_skills.exists() {
            return true;
        }
    }
    false
}

/// Resolve the project trust decision for `cwd` (spec section 5.6).
///
/// Order: CLI override, saved decision for cwd or the nearest ancestor,
/// `defaultProjectTrust`, then the interactive prompt (non-interactive `ask`
/// means `never`). Without protected resources no prompt is needed and the
/// saved decision or `true` applies, matching pi.
pub fn resolve(
    cwd: &Path,
    store: &TrustStore,
    override_decision: Option<bool>,
    default: DefaultProjectTrust,
    context: TrustContext,
) -> Result<bool, AppError> {
    if let Some(decision) = override_decision {
        return Ok(decision);
    }

    if !has_trust_requiring_resources(cwd) {
        return Ok(store.get(cwd)?.map(|entry| entry.decision).unwrap_or(true));
    }

    if let Some(entry) = store.get(cwd)? {
        return Ok(entry.decision);
    }

    match default {
        DefaultProjectTrust::Always => return Ok(true),
        DefaultProjectTrust::Never => return Ok(false),
        DefaultProjectTrust::Ask => {}
    }

    if !context.interactive {
        return Ok(false);
    }

    let decision = match context.answer {
        Some(answer) => answer,
        None => ask()?,
    };
    store.set(cwd, decision)?;
    Ok(decision)
}

/// Prompt on stderr and read one line from stdin; empty or anything but `y`
/// means no.
fn ask() -> Result<bool, AppError> {
    let mut stderr = std::io::stderr();
    write!(stderr, "{PROMPT} ")
        .and_then(|()| stderr.flush())
        .map_err(|err| AppError::runtime(format!("cannot write the trust prompt: {err}")))?;

    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|err| AppError::runtime(format!("cannot read the trust answer: {err}")))?;
    let answer = answer.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn canonical(path: &Path) -> PathBuf {
        fs::canonicalize(path).unwrap()
    }

    #[test]
    fn missing_trust_file_has_no_decisions() {
        let temp = tempfile::tempdir().unwrap();
        let store = TrustStore::new(temp.path());
        assert_eq!(store.get(temp.path()).unwrap(), None);
        assert_eq!(store.path(), temp.path().join("trust.json"));
    }

    #[test]
    fn saved_decisions_apply_to_the_project_and_descendants() {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical(temp.path());
        let project = root.join("project");
        let nested = project.join("pkg/nested");
        fs::create_dir_all(&nested).unwrap();
        let store = TrustStore::new(&root.join("agent"));

        store.set(&project, false).unwrap();
        assert_eq!(
            store.get(&nested).unwrap().map(|entry| entry.decision),
            Some(false)
        );
        assert_eq!(store.get(&project).unwrap().unwrap().path, project.clone());

        store.set(&nested, true).unwrap();
        assert_eq!(
            store.get(&nested).unwrap().map(|entry| entry.decision),
            Some(true)
        );
        assert_eq!(
            store.get(&project).unwrap().map(|entry| entry.decision),
            Some(false),
            "a nearer decision wins"
        );
    }

    #[test]
    fn writes_sorted_two_space_json_with_a_trailing_newline() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let first = temp.path().join("zeta");
        let second = temp.path().join("alpha");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let store = TrustStore::new(&agent);

        store.set(&first, true).unwrap();
        store.set(&second, false).unwrap();

        let text = fs::read_to_string(agent.join("trust.json")).unwrap();
        let expected = format!(
            "{{\n  \"{}\": false,\n  \"{}\": true\n}}\n",
            canonical(&second).display(),
            canonical(&first).display()
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn updates_preserve_unrelated_entries() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        write_file(
            &agent.join("trust.json"),
            &format!(
                "{{\n  \"/somewhere/else\": true,\n  \"{}\": false\n}}\n",
                canonical(&project).display()
            ),
        );
        let store = TrustStore::new(&agent);

        store.set(&project, true).unwrap();

        let text = fs::read_to_string(agent.join("trust.json")).unwrap();
        assert!(text.contains("\"/somewhere/else\": true"));
        assert!(text.contains(&format!("\"{}\": true", canonical(&project).display())));
        assert!(!text.contains(&format!("\"{}\": false", canonical(&project).display())));
    }

    #[test]
    fn set_many_can_remove_a_decision() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        let store = TrustStore::new(&agent);

        store.set(&project, true).unwrap();
        store.set_many(&[(project.clone(), None)]).unwrap();

        assert_eq!(store.get(&project).unwrap(), None);
    }

    #[test]
    fn invalid_files_are_configuration_errors_and_are_not_overwritten() {
        for (content, expected) in [
            ("{ nope", "invalid trust store"),
            ("[]", "expected an object"),
            ("{\"/a\": 1}", "must be true, false, or null"),
            ("{\"/a\": \"yes\"}", "must be true, false, or null"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let agent = temp.path().join("agent");
            write_file(&agent.join("trust.json"), content);
            let store = TrustStore::new(&agent);

            let err = store.get(temp.path()).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{content}");
            assert!(err.to_string().contains(expected), "{content}: {err}");

            let err = store.set(temp.path(), true).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{content}");
            assert_eq!(
                fs::read_to_string(agent.join("trust.json")).unwrap(),
                content,
                "the invalid file is left untouched"
            );
        }
    }

    #[test]
    fn null_is_treated_as_no_decision_and_is_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        write_file(
            &agent.join("trust.json"),
            &format!("{{\"{}\": null}}", canonical(&project).display()),
        );
        let store = TrustStore::new(&agent);

        assert_eq!(store.get(&project).unwrap(), None);
        let other = temp.path().join("other");
        fs::create_dir_all(&other).unwrap();
        store.set(&other, true).unwrap();
        let text = fs::read_to_string(agent.join("trust.json")).unwrap();
        assert!(text.contains(": null"));
    }

    #[cfg(unix)]
    #[test]
    fn decisions_use_canonical_paths_through_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        fs::create_dir_all(&real).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let store = TrustStore::new(&temp.path().join("agent"));

        store.set(&link, true).unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(text.contains(&canonical(&real).display().to_string()));
        assert_eq!(
            store.get(&real).unwrap().map(|entry| entry.decision),
            Some(true)
        );
        assert_eq!(
            store.get(&link).unwrap().map(|entry| entry.decision),
            Some(true)
        );
    }

    #[test]
    fn the_lock_is_separate_and_serializes_writers() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&agent).unwrap();
        let store = TrustStore::new(&agent);

        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(agent.join("trust.json.lock"))
            .unwrap();
        lock.lock_exclusive().unwrap();

        let err = store.set(&project, true).unwrap_err();
        assert!(err.to_string().contains("cannot lock the trust store"));
        assert!(
            !agent.join("trust.json").exists(),
            "a locked store is not partially written"
        );

        FileExt::unlock(&lock).unwrap();
        store.set(&project, true).unwrap();
        assert_eq!(
            store.get(&project).unwrap().map(|entry| entry.decision),
            Some(true)
        );
    }

    #[test]
    fn detection_matches_the_protected_resource_list() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&home).unwrap();

        assert!(!has_trust_requiring_resources_with_home(
            &project,
            Some(&home)
        ));

        for entry in PROTECTED_PROJECT_RESOURCES {
            let path = project.join(".pi").join(entry);
            if entry.ends_with(".json") || entry.ends_with(".md") {
                write_file(&path, "");
            } else {
                fs::create_dir_all(&path).unwrap();
            }
            assert!(
                has_trust_requiring_resources_with_home(&project, Some(&home)),
                "{entry} must require trust"
            );
            if path.is_dir() {
                fs::remove_dir_all(&path).unwrap();
            } else {
                fs::remove_file(&path).unwrap();
            }
        }

        write_file(&project.join("AGENTS.md"), "rules");
        write_file(&project.join("CLAUDE.md"), "rules");
        assert!(
            !has_trust_requiring_resources_with_home(&project, Some(&home)),
            "AGENTS.md and CLAUDE.md are never gated"
        );
    }

    #[test]
    fn ancestor_agents_skills_require_trust_but_the_user_directory_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        let project = repo.join("pkg");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&home).unwrap();

        write_file(&repo.join(".agents/skills/demo/SKILL.md"), "");
        assert!(has_trust_requiring_resources_with_home(
            &project,
            Some(&home)
        ));

        fs::remove_dir_all(repo.join(".agents")).unwrap();
        write_file(&home.join(".agents/skills/demo/SKILL.md"), "");
        assert!(
            !has_trust_requiring_resources_with_home(&home.join("pkg"), Some(&home)),
            "~/.agents/skills is always trusted"
        );
        assert!(!has_trust_requiring_resources_with_home(&home, Some(&home)));
    }

    #[test]
    fn resolution_order_is_override_saved_default_then_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(project.join(".pi/skills")).unwrap();
        fs::write(project.join(".pi/settings.json"), "{}").unwrap();
        let store = TrustStore::new(&temp.path().join("agent"));

        // No saved decision, non-interactive ask -> never.
        assert!(
            !resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Ask,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
        assert!(
            !store.path().exists(),
            "a non-interactive ask writes nothing"
        );

        // defaultProjectTrust always/never.
        assert!(
            resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Always,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
        assert!(
            !resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Never,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );

        // A saved decision beats the default.
        store.set(&project, false).unwrap();
        assert!(
            !resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Always,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
        store.set(&project, true).unwrap();
        assert!(
            resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Never,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );

        // The CLI override beats both.
        assert!(
            !resolve(
                &project,
                &store,
                Some(false),
                DefaultProjectTrust::Always,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
        assert!(
            resolve(
                &project,
                &store,
                Some(true),
                DefaultProjectTrust::Never,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
    }

    #[test]
    fn a_parent_decision_applies_to_a_nested_project() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        let project = parent.join("project");
        fs::create_dir_all(project.join(".pi/skills")).unwrap();
        fs::write(project.join(".pi/settings.json"), "{}").unwrap();
        let store = TrustStore::new(&temp.path().join("agent"));
        store.set(&parent, true).unwrap();

        assert!(
            resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Never,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
        store.set(&parent, false).unwrap();
        assert!(
            !resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Always,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
    }

    #[test]
    fn without_protected_resources_no_prompt_is_needed() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("AGENTS.md"), "rules").unwrap();
        let store = TrustStore::new(&temp.path().join("agent"));

        assert!(
            resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Ask,
                TrustContext::with_answer(false)
            )
            .unwrap()
        );
        assert!(!store.path().exists());

        // A saved decision still applies when it exists.
        store.set(&project, false).unwrap();
        assert!(
            !resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Always,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
    }

    #[test]
    fn an_interactive_answer_is_saved_for_next_time() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(project.join(".pi/prompts")).unwrap();
        fs::write(project.join(".pi/settings.json"), "{}").unwrap();
        let store = TrustStore::new(&temp.path().join("agent"));

        assert!(
            resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Ask,
                TrustContext::with_answer(true)
            )
            .unwrap()
        );
        assert_eq!(
            store.get(&project).unwrap().map(|entry| entry.decision),
            Some(true)
        );

        // The next run uses the saved decision without prompting.
        assert!(
            resolve(
                &project,
                &store,
                None,
                DefaultProjectTrust::Ask,
                TrustContext::NON_INTERACTIVE
            )
            .unwrap()
        );
    }

    #[test]
    fn cli_overrides_prefer_no_approve_when_both_are_used() {
        assert_eq!(cli_override(false, false), None);
        assert_eq!(cli_override(true, false), Some(true));
        assert_eq!(cli_override(false, true), Some(false));
        assert_eq!(cli_override(true, true), Some(false));
    }

    #[test]
    fn prompt_text_matches_the_spec() {
        assert_eq!(PROMPT, "Trust project resources? [y/N]");
    }
}
