//! Reading and writing the preferences a client may change.
//!
//! Two kinds of preference exist here, and they persist in different places:
//!
//! - **Session defaults** — default model, thinking level, tool preset, whether
//!   thinking is shown — belong to picro itself. They live in
//!   `<agent-dir>/settings.json`, which the CLI and the TUI read too, so a change
//!   made in the browser is a change made everywhere.
//! - **Appearance** — theme, font size, chat width — is a property of the viewer,
//!   not of the project. It stays in the browser, and sending it to the server
//!   would only let one device overwrite another's choice.
//!
//! Only keys picro actually implements are accepted. A write that names anything
//! else is refused rather than ignored, so a page cannot believe it saved a
//! setting that has no effect.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::config::settings::{self, Settings};
use crate::config::{self, Diagnostics};

/// Keys a client may change through the settings API.
///
/// Each one is a real picro setting with a defined effect; a key outside this
/// list has no meaning yet, and the API says so instead of storing it.
pub const WRITABLE: &[&str] = &[
    "defaultProvider",
    "defaultModel",
    "defaultThinkingLevel",
    "defaultTools",
    "hideThinkingBlock",
];

/// Which file a write targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// `<agent-dir>/settings.json`, shared with the CLI and the TUI.
    User,
    /// `<cwd>/.pi/settings.json`, which only a trusted project applies.
    Project,
}

impl Scope {
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.unwrap_or("user") {
            "user" => Ok(Self::User),
            "project" => Ok(Self::Project),
            other => Err(format!(
                "unknown settings scope '{other}'; use user or project"
            )),
        }
    }
}

/// What the settings panel shows.
pub fn read(agent_dir: &Path, scope: Scope, project: Option<&Path>) -> Result<Value, String> {
    let settings = merged(agent_dir, project)?;
    let raw = match scope {
        Scope::User => read_value(&config::paths::settings_path(agent_dir))?,
        Scope::Project => match project {
            Some(project) => read_value(&project.join(".pi").join("settings.json"))?,
            None => Value::Object(Map::new()),
        },
    };

    // The effective values come from the merge; the raw object shows what this
    // scope itself records, which is what a write would replace.
    Ok(json!({
        "effective": effective(&settings),
        "raw": raw,
        "writable": WRITABLE,
        "scope": match scope {
            Scope::User => "user",
            Scope::Project => "project",
        },
        "paths": {
            "user": config::paths::settings_path(agent_dir).display().to_string(),
            "project": project.map(|project| project.join(".pi").join("settings.json").display().to_string()),
        },
    }))
}

/// Apply changes and persist them, returning the new effective settings.
///
/// The file is read, the named keys are replaced (or removed when the value is
/// `null`), and the result is written back. Everything not named is untouched,
/// so a client that only changes the theme cannot accidentally clear the shell
/// configuration.
pub fn write(
    agent_dir: &Path,
    scope: Scope,
    project: Option<&Path>,
    changes: &Map<String, Value>,
) -> Result<Value, String> {
    if changes.is_empty() {
        return Err("no settings were given".to_string());
    }
    for key in changes.keys() {
        if !WRITABLE.contains(&key.as_str()) {
            return Err(format!(
                "setting '{key}' is not supported by picro; writable settings: {}",
                WRITABLE.join(", ")
            ));
        }
    }
    validate(changes)?;

    let path = match scope {
        Scope::User => config::paths::settings_path(agent_dir),
        Scope::Project => match project {
            Some(project) => project.join(".pi").join("settings.json"),
            None => return Err("no project folder was given".to_string()),
        },
    };

    let mut value = read_value(&path)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| format!("{} does not hold a JSON object", path.display()))?;
    for (key, new) in changes {
        if new.is_null() {
            object.remove(key);
        } else {
            object.insert(key.clone(), new.clone());
        }
    }

    // The write has to produce a settings file picro can read back; a value that
    // parses now but not after the round trip would leave the CLI broken.
    let mut diagnostics = Diagnostics::new();
    let text = serde_json::to_string_pretty(&value).map_err(|err| err.to_string())?;
    settings::parse(&value, &mut diagnostics).map_err(|err| err.to_string())?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    std::fs::write(&path, format!("{text}\n"))
        .map_err(|err| format!("cannot write {}: {err}", path.display()))?;

    read(agent_dir, scope, project)
}

/// Check values that have a closed set of choices.
fn validate(changes: &Map<String, Value>) -> Result<(), String> {
    if let Some(level) = changes.get("defaultThinkingLevel") {
        if !level.is_null() {
            let text = level
                .as_str()
                .ok_or_else(|| "`defaultThinkingLevel` must be a string".to_string())?;
            if crate::model::ThinkingLevel::parse(text).is_none() {
                return Err(format!(
                    "unknown thinking level '{text}'; use one of {}",
                    crate::model::ThinkingLevel::ALL
                        .iter()
                        .map(|level| level.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }

    if let Some(tools) = changes.get("defaultTools") {
        if !tools.is_null() {
            let Value::Array(names) = tools else {
                return Err("`defaultTools` must be an array of tool names".to_string());
            };
            for name in names {
                let Some(name) = name.as_str() else {
                    return Err("`defaultTools` must be an array of tool names".to_string());
                };
                if !crate::tools::BUILTIN_NAMES.contains(&name) {
                    return Err(format!(
                        "unknown tool '{name}'; available: {}",
                        crate::tools::BUILTIN_NAMES.join(", ")
                    ));
                }
            }
        }
    }

    for key in ["defaultProvider", "defaultModel"] {
        if let Some(value) = changes.get(key) {
            if !value.is_null() && !value.is_string() {
                return Err(format!("`{key}` must be a string"));
            }
        }
    }

    if let Some(value) = changes.get("hideThinkingBlock") {
        if !value.is_null() && !value.is_boolean() {
            return Err("`hideThinkingBlock` must be a boolean".to_string());
        }
    }

    Ok(())
}

/// The settings a session would resolve with.
fn merged(agent_dir: &Path, project: Option<&Path>) -> Result<Settings, String> {
    let mut diagnostics = Diagnostics::new();
    settings::load_with_project(agent_dir, project, &mut diagnostics).map_err(|err| err.to_string())
}

/// One file's JSON object, or an empty object when it does not exist.
fn read_value(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            let value: Value =
                serde_json::from_str(text).map_err(|err| format!("{}: {err}", path.display()))?;
            if value.is_object() {
                Ok(value)
            } else {
                Err(format!("{} does not hold a JSON object", path.display()))
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Value::Object(Map::new())),
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    }
}

/// The subset of settings the panel displays.
fn effective(settings: &Settings) -> Value {
    json!({
        "defaultProvider": settings.default_provider,
        "defaultModel": settings.default_model,
        "defaultThinkingLevel": settings.default_thinking_level.map(|level| level.as_str()),
        "defaultTools": settings.default_tools,
        "hideThinkingBlock": settings.hide_thinking_block,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn changes(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect()
    }

    #[test]
    fn a_fresh_agent_directory_reads_defaults() {
        let agent = agent();
        let value = read(agent.path(), Scope::User, None).unwrap();
        assert_eq!(value["effective"]["hideThinkingBlock"], json!(false));
        assert!(
            value["writable"]
                .as_array()
                .unwrap()
                .contains(&json!("defaultModel"))
        );
        assert_eq!(value["scope"], json!("user"));
    }

    #[test]
    fn a_write_is_read_back_from_the_file() {
        let agent = agent();
        let written = write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[
                ("defaultProvider", json!("faux")),
                ("defaultModel", json!("faux-1")),
                ("defaultThinkingLevel", json!("high")),
                ("defaultTools", json!(["read", "bash"])),
            ]),
        )
        .unwrap();

        assert_eq!(written["effective"]["defaultProvider"], json!("faux"));
        assert_eq!(written["effective"]["defaultModel"], json!("faux-1"));
        assert_eq!(written["effective"]["defaultThinkingLevel"], json!("high"));
        assert_eq!(
            written["effective"]["defaultTools"],
            json!(["read", "bash"])
        );

        // A fresh read sees the same values, which is what a restart does.
        let again = read(agent.path(), Scope::User, None).unwrap();
        assert_eq!(again["effective"], written["effective"]);
    }

    #[test]
    fn other_keys_in_the_file_are_left_alone() {
        let agent = agent();
        let path = config::paths::settings_path(agent.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"shellPath":"/bin/zsh","hideThinkingBlock":false}"#,
        )
        .unwrap();

        write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[("hideThinkingBlock", json!(true))]),
        )
        .unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("/bin/zsh"), "{text}");
        assert!(text.contains("\"hideThinkingBlock\": true"), "{text}");
    }

    #[test]
    fn a_null_value_removes_the_key() {
        let agent = agent();
        write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[("defaultModel", json!("faux-1"))]),
        )
        .unwrap();

        let after = write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[("defaultModel", Value::Null)]),
        )
        .unwrap();
        assert_eq!(after["effective"]["defaultModel"], Value::Null);
        assert!(
            after["raw"].get("defaultModel").is_none(),
            "{}",
            after["raw"]
        );
    }

    #[test]
    fn an_unsupported_key_is_refused_and_names_the_writable_ones() {
        let agent = agent();
        let error = write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[("theme", json!("dark"))]),
        )
        .unwrap_err();
        assert!(error.contains("theme"), "{error}");
        assert!(error.contains("defaultModel"), "{error}");
    }

    #[test]
    fn a_bad_thinking_level_is_refused_with_the_choices() {
        let agent = agent();
        let error = write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[("defaultThinkingLevel", json!("turbo"))]),
        )
        .unwrap_err();
        assert!(error.contains("turbo"), "{error}");
        assert!(error.contains("high"), "{error}");
    }

    #[test]
    fn an_unknown_tool_is_refused() {
        let agent = agent();
        let error = write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[("defaultTools", json!(["read", "teleport"]))]),
        )
        .unwrap_err();
        assert!(error.contains("teleport"), "{error}");
    }

    #[test]
    fn a_wrong_type_is_refused() {
        let agent = agent();
        for (key, value) in [
            ("hideThinkingBlock", json!("yes")),
            ("defaultProvider", json!(5)),
            ("defaultTools", json!("read")),
        ] {
            let error =
                write(agent.path(), Scope::User, None, &changes(&[(key, value)])).unwrap_err();
            assert!(error.contains(key), "{key}: {error}");
        }
    }

    #[test]
    fn an_empty_change_set_is_refused() {
        let agent = agent();
        let error = write(agent.path(), Scope::User, None, &Map::new()).unwrap_err();
        assert!(error.contains("no settings"), "{error}");
    }

    #[test]
    fn a_corrupt_file_is_reported_rather_than_overwritten() {
        let agent = agent();
        let path = config::paths::settings_path(agent.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();

        let error = write(
            agent.path(),
            Scope::User,
            None,
            &changes(&[("defaultModel", json!("x"))]),
        )
        .unwrap_err();
        assert!(error.contains("settings.json"), "{error}");
        // The broken file is still there, so its owner can fix it.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
    }

    #[test]
    fn a_project_write_targets_the_project_file() {
        let agent = agent();
        let project = tempfile::tempdir().unwrap();
        write(
            agent.path(),
            Scope::Project,
            Some(project.path()),
            &changes(&[("hideThinkingBlock", json!(true))]),
        )
        .unwrap();

        let project_path = project.path().join(".pi").join("settings.json");
        assert!(project_path.is_file());
        let text = std::fs::read_to_string(&project_path).unwrap();
        assert!(text.contains("hideThinkingBlock"), "{text}");
        // The user file was not created by a project write.
        assert!(!config::paths::settings_path(agent.path()).exists());
    }

    #[test]
    fn a_project_write_without_a_folder_is_refused() {
        let agent = agent();
        let error = write(
            agent.path(),
            Scope::Project,
            None,
            &changes(&[("hideThinkingBlock", json!(true))]),
        )
        .unwrap_err();
        assert!(error.contains("project folder"), "{error}");
    }

    #[test]
    fn a_scope_name_is_validated() {
        assert_eq!(Scope::parse(None).unwrap(), Scope::User);
        assert_eq!(Scope::parse(Some("project")).unwrap(), Scope::Project);
        let error = Scope::parse(Some("global")).unwrap_err();
        assert!(error.contains("global"), "{error}");
    }
}
