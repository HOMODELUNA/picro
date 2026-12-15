//! `settings.json` parsing, defaults, and merge rules (spec sections 5.2/5.3).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::config::{Diagnostics, paths};
use crate::error::AppError;
use crate::model::ThinkingLevel;

/// Built-in default tools (spec section 8.1).
pub const DEFAULT_TOOLS: [&str; 4] = ["read", "bash", "edit", "write"];

/// How the interactive UI presents the transcript (spec section 11.11).
///
/// The value is resolved from `tuiMode` (spec section 5.3) or `--tui-mode`
/// (spec section 4.6). It lives here, with the other settings enums, so the
/// `config` layer never depends on `tui`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewportMode {
    /// Alternate screen with a transcript that fills the area above the dock.
    #[default]
    Fullscreen,
    /// The v1 inline viewport that commits finished lines to the scrollback.
    Inline,
}

impl ViewportMode {
    /// Parse a `tuiMode` setting or `--tui-mode` value.
    ///
    /// `regular` is pi's legacy name for the inline viewport and maps to
    /// [`ViewportMode::Inline`].
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fullscreen" => Some(Self::Fullscreen),
            "inline" | "regular" => Some(Self::Inline),
            _ => None,
        }
    }

    pub fn is_fullscreen(self) -> bool {
        self == Self::Fullscreen
    }
}

/// `quietStartup` values (spec section 11.7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QuietStartup {
    /// Show the full startup summary.
    #[default]
    False,
    /// Show only the first startup line.
    True,
    /// Show the first line and the shortcut hint.
    Header,
}

/// How an unresolved project trust decision is handled (spec section 5.6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DefaultProjectTrust {
    /// Ask in interactive mode; print and JSON mode treat this as `never`.
    #[default]
    Ask,
    /// Trust project resources without asking.
    Always,
    /// Never load project resources unless `--approve` is used.
    Never,
}

/// Automatic compaction settings (spec sections 5.3 and 10.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionSettings {
    /// Whether the automatic threshold check may compact.
    pub enabled: bool,
    /// Headroom kept free in the context window for the next response.
    pub reserve_tokens: u64,
    /// Approximate number of recent tokens to keep uncompacted.
    pub keep_recent_tokens: u64,
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            reserve_tokens: 16_384,
            keep_recent_tokens: 20_000,
        }
    }
}

/// Transient provider retry policy (spec sections 5.3 and 6.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetrySettings {
    /// Whether transient provider failures are retried at all.
    pub enabled: bool,
    /// Number of retries after the initial attempt.
    pub max_retries: usize,
    /// Delay before the first retry; later retries double it.
    pub base_delay_ms: u64,
    /// Upper bound for every retry delay, including `Retry-After`.
    pub max_agent_delay_ms: u64,
}

impl Default for RetrySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_retries: 3,
            base_delay_ms: 2_000,
            max_agent_delay_ms: 60_000,
        }
    }
}

/// Settings that influence model selection and the interactive UI in v1.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    pub default_thinking_level: Option<ThinkingLevel>,
    pub model_thinking_levels: BTreeMap<String, Option<ThinkingLevel>>,
    pub enabled_models: Vec<String>,
    pub default_tools: Option<Vec<String>>,
    /// `sessionDir`: an explicit session directory, used before the default
    /// under the agent directory (spec sections 5.3 and 10.7).
    pub session_dir: Option<PathBuf>,
    /// Shell used by the `bash` tool; falls back to `$SHELL`, `/bin/bash`, then
    /// `/bin/sh` when unset (spec sections 5.3 and 8.3).
    pub shell_path: Option<String>,
    /// Prepended to every `bash` command, separated by a newline.
    pub shell_command_prefix: Option<String>,
    /// `hideThinkingBlock`: do not put thinking blocks into the transcript
    /// (spec section 11.6).
    pub hide_thinking_block: bool,
    /// `quietStartup`: how much of the startup summary to show (spec 11.7).
    pub quiet_startup: QuietStartup,
    /// `compaction`: automatic context compaction thresholds (spec 10.8).
    pub compaction: CompactionSettings,
    /// `retry`: transient provider retry policy (spec 6.7).
    pub retry: RetrySettings,
    /// `skills`: additional skill files or directories. User and project lists
    /// are concatenated by [`merge`] (spec sections 5.2 and 9.7).
    pub skills: Vec<String>,
    /// `enableSkillCommands`: show `/skill:<name>` in command completion.
    /// Manually typed skill commands work either way (spec section 9.7).
    pub enable_skill_commands: bool,
    /// `prompts`: additional prompt template files or directories. User and
    /// project lists are concatenated by [`merge`] (spec sections 5.2 and 9.8).
    pub prompts: Vec<String>,
    /// `defaultProjectTrust`: how an unresolved project trust decision is
    /// handled. User-level only; project settings cannot change it.
    pub default_project_trust: DefaultProjectTrust,
    /// `tuiMode`: the interactive viewport (spec section 11.11). Fullscreen is
    /// the v0.2 default; `regular` maps to the Inline compatibility mode.
    pub tui_mode: ViewportMode,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_provider: None,
            default_model: None,
            default_thinking_level: None,
            model_thinking_levels: BTreeMap::new(),
            enabled_models: Vec::new(),
            default_tools: None,
            session_dir: None,
            shell_path: None,
            shell_command_prefix: None,
            hide_thinking_block: false,
            quiet_startup: QuietStartup::False,
            compaction: CompactionSettings::default(),
            retry: RetrySettings::default(),
            skills: Vec::new(),
            enable_skill_commands: true,
            prompts: Vec::new(),
            default_project_trust: DefaultProjectTrust::Ask,
            tui_mode: ViewportMode::Fullscreen,
        }
    }
}

/// Top-level keys recognized by v1.
const KNOWN_KEYS: &[&str] = &[
    "defaultProvider",
    "defaultModel",
    "defaultThinkingLevel",
    "modelThinkingLevels",
    "enabledModels",
    "defaultTools",
    "sessionDir",
    "compaction",
    "defaultProjectTrust",
    "shellPath",
    "shellCommandPrefix",
    "retry",
    "httpIdleTimeoutMs",
    "hideThinkingBlock",
    "quietStartup",
    "enableSkillCommands",
    "skills",
    "prompts",
    "tuiMode",
    "theme",
    "transport",
    "packages",
    "extensions",
];

/// Keys that are recognized but ignored in this build.
const IGNORED_KEYS: &[&str] = &["theme", "packages", "extensions"];

/// Nested object keys validated for unknown members.
const NESTED_KEYS: &[(&str, &[&str])] = &[
    (
        "compaction",
        &["enabled", "reserveTokens", "keepRecentTokens"],
    ),
    (
        "retry",
        &["enabled", "maxRetries", "baseDelayMs", "maxAgentDelayMs"],
    ),
];

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawSettings {
    default_provider: Option<String>,
    default_model: Option<String>,
    default_thinking_level: Option<String>,
    model_thinking_levels: Option<BTreeMap<String, Option<String>>>,
    enabled_models: Option<Vec<String>>,
    default_tools: Option<Vec<String>>,
    session_dir: Option<String>,
    shell_path: Option<String>,
    shell_command_prefix: Option<String>,
    hide_thinking_block: bool,
    quiet_startup: Option<Value>,
    compaction: Option<RawCompaction>,
    retry: Option<RawRetry>,
    skills: Option<Vec<String>>,
    enable_skill_commands: Option<bool>,
    prompts: Option<Vec<String>>,
    default_project_trust: Option<String>,
    tui_mode: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawCompaction {
    enabled: Option<bool>,
    reserve_tokens: Option<u64>,
    keep_recent_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawRetry {
    enabled: Option<bool>,
    max_retries: Option<usize>,
    base_delay_ms: Option<u64>,
    max_agent_delay_ms: Option<u64>,
}

/// Load `<agent-dir>/settings.json`; a missing file means defaults.
pub fn load(agent_dir: &Path, diagnostics: &mut Diagnostics) -> Result<Settings, AppError> {
    let path = paths::settings_path(agent_dir);
    match fs::read_to_string(&path) {
        Ok(text) => {
            let value: Value = serde_json::from_str(&text)
                .map_err(|err| AppError::config(format!("{}: {err}", path.display())))?;
            parse(&value, diagnostics)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Settings::default()),
        Err(err) => Err(AppError::config(format!(
            "cannot read {}: {err}",
            path.display()
        ))),
    }
}

/// Load and merge user settings with project settings (higher priority).
///
/// Project settings are passed explicitly because they are only merged for
/// trusted projects.
pub fn load_with_project(
    agent_dir: &Path,
    project_dir: Option<&Path>,
    diagnostics: &mut Diagnostics,
) -> Result<Settings, AppError> {
    let mut value = read_optional_value(&paths::settings_path(agent_dir))?.unwrap_or(Value::Null);

    if let Some(project_dir) = project_dir {
        let project_path = project_dir.join(".pi").join("settings.json");
        if let Some(project) = read_optional_value(&project_path)? {
            value = merge_project(value, project);
        }
    }

    if value.is_null() {
        return Ok(Settings::default());
    }
    parse(&value, diagnostics)
}

fn read_optional_value(path: &PathBuf) -> Result<Option<Value>, AppError> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| AppError::config(format!("{}: {err}", path.display()))),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AppError::config(format!(
            "cannot read {}: {err}",
            path.display()
        ))),
    }
}

/// Read only the project `sessionDir` before trust is resolved (spec 5.2).
///
/// The rest of an untrusted project's settings must not be loaded early, so this
/// extracts the single key without merging or validating the other members. An
/// unreadable or malformed project file yields `None`; a trusted run reports the
/// real error through [`load_with_project`].
pub fn read_project_session_dir(project_dir: &Path) -> Option<PathBuf> {
    let path = project_dir.join(".pi").join("settings.json");
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()?;
    value
        .get("sessionDir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
}

/// Keys that only the user-level settings file may set (spec section 5.3).
const USER_ONLY_KEYS: &[&str] = &["defaultProjectTrust"];

/// Merge trusted project settings over user settings.
///
/// User-only keys (currently `defaultProjectTrust`) keep the user value: a
/// project cannot change how picro decides to trust it. Every other key follows
/// [`merge`].
pub fn merge_project(base: Value, overlay: Value) -> Value {
    let overlay = match overlay {
        Value::Object(mut map) => {
            for key in USER_ONLY_KEYS {
                map.remove(*key);
            }
            Value::Object(map)
        }
        other => other,
    };
    merge(base, overlay)
}

/// Deep-merge `overlay` onto `base` and return the result.
///
/// Objects merge recursively. `defaultTools` and resource lists follow the
/// special rules from spec sections 5.2 and 8.1; every other array or scalar is
/// replaced by the overlay value.
pub fn merge(base: Value, overlay: Value) -> Value {
    match (base, overlay) {
        (Value::Object(mut base_map), Value::Object(overlay_map)) => {
            for (key, overlay_value) in overlay_map {
                let merged = match base_map.remove(&key) {
                    None => overlay_value,
                    Some(base_value) => match key.as_str() {
                        "defaultTools" => merge_tool_list(base_value, overlay_value),
                        "skills" | "prompts" => merge_resource_list(base_value, overlay_value),
                        _ => merge(base_value, overlay_value),
                    },
                };
                base_map.insert(key, merged);
            }
            Value::Object(base_map)
        }
        (_, overlay) => overlay,
    }
}

fn merge_resource_list(base: Value, overlay: Value) -> Value {
    match (base, overlay) {
        (Value::Array(mut base_items), Value::Array(overlay_items)) => {
            base_items.extend(overlay_items);
            Value::Array(base_items)
        }
        (_, overlay) => overlay,
    }
}

fn merge_tool_list(base: Value, overlay: Value) -> Value {
    match (base, overlay) {
        (Value::Array(base_items), Value::Array(overlay_items)) => {
            let base_names = base_items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>();
            let overlay_names = overlay_items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>();
            Value::Array(
                apply_tool_list(base_names, &overlay_names)
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            )
        }
        (_, overlay) => overlay,
    }
}

/// Apply spec 8.1 ordering: pure names replace the inherited selection, then
/// `+name`/`-name` entries adjust it in order. A list with only adjustments
/// modifies the inherited selection.
fn apply_tool_list(inherited: Vec<String>, entries: &[String]) -> Vec<String> {
    let pure = entries
        .iter()
        .filter(|entry| !entry.starts_with('+') && !entry.starts_with('-'))
        .cloned()
        .collect::<Vec<_>>();

    let mut selection = if pure.is_empty() { inherited } else { pure };

    for entry in entries {
        if let Some(name) = entry.strip_prefix('+') {
            if !name.is_empty() && !selection.iter().any(|item| item == name) {
                selection.push(name.to_string());
            }
        } else if let Some(name) = entry.strip_prefix('-') {
            selection.retain(|item| item != name);
        }
    }

    selection
}

/// Parse a settings JSON document and report unknown keys once.
pub fn parse(value: &Value, diagnostics: &mut Diagnostics) -> Result<Settings, AppError> {
    let object = value
        .as_object()
        .ok_or_else(|| AppError::config("settings.json must be a JSON object"))?;

    warn_unknown_keys(object, diagnostics);

    let raw: RawSettings = serde_json::from_value(value.clone())
        .map_err(|err| AppError::config(format!("invalid settings.json: {err}")))?;

    let default_thinking_level = match raw.default_thinking_level {
        None => None,
        Some(level) => Some(parse_thinking_level("defaultThinkingLevel", &level)?),
    };

    let mut model_thinking_levels = BTreeMap::new();
    for (key, level) in raw.model_thinking_levels.unwrap_or_default() {
        let level = match level {
            None => None,
            Some(level) => Some(parse_thinking_level(
                &format!("modelThinkingLevels.{key}"),
                &level,
            )?),
        };
        model_thinking_levels.insert(key, level);
    }

    let quiet_startup = match raw.quiet_startup {
        None => QuietStartup::False,
        Some(Value::Bool(false)) => QuietStartup::False,
        Some(Value::Bool(true)) => QuietStartup::True,
        Some(Value::String(value)) if value == "header" => QuietStartup::Header,
        Some(other) => {
            return Err(AppError::config(format!(
                "invalid quietStartup value {other}; expected false, true, or \"header\""
            )));
        }
    };

    let compaction = match raw.compaction {
        None => CompactionSettings::default(),
        Some(raw) => CompactionSettings {
            enabled: raw.enabled.unwrap_or(true),
            reserve_tokens: raw
                .reserve_tokens
                .unwrap_or(CompactionSettings::default().reserve_tokens),
            keep_recent_tokens: raw
                .keep_recent_tokens
                .unwrap_or(CompactionSettings::default().keep_recent_tokens),
        },
    };

    let default_project_trust = match raw.default_project_trust.as_deref() {
        None => DefaultProjectTrust::Ask,
        Some("ask") => DefaultProjectTrust::Ask,
        Some("always") => DefaultProjectTrust::Always,
        Some("never") => DefaultProjectTrust::Never,
        Some(other) => {
            return Err(AppError::config(format!(
                "invalid defaultProjectTrust value '{other}'; expected one of ask, always, never"
            )));
        }
    };

    let retry = match raw.retry {
        None => RetrySettings::default(),
        Some(raw) => RetrySettings {
            enabled: raw.enabled.unwrap_or(true),
            max_retries: raw
                .max_retries
                .unwrap_or(RetrySettings::default().max_retries),
            base_delay_ms: raw
                .base_delay_ms
                .unwrap_or(RetrySettings::default().base_delay_ms),
            max_agent_delay_ms: raw
                .max_agent_delay_ms
                .unwrap_or(RetrySettings::default().max_agent_delay_ms),
        },
    };

    let tui_mode = match raw.tui_mode.as_deref() {
        None => ViewportMode::Fullscreen,
        Some(value) => ViewportMode::parse(value).ok_or_else(|| {
            AppError::config(format!(
                "invalid tuiMode value '{value}'; expected one of fullscreen, inline, regular"
            ))
        })?,
    };

    Ok(Settings {
        default_provider: raw.default_provider,
        default_model: raw.default_model,
        default_thinking_level,
        model_thinking_levels,
        enabled_models: raw.enabled_models.unwrap_or_default(),
        default_tools: raw.default_tools,
        session_dir: raw.session_dir.map(PathBuf::from),
        shell_path: raw.shell_path,
        shell_command_prefix: raw.shell_command_prefix,
        hide_thinking_block: raw.hide_thinking_block,
        quiet_startup,
        compaction,
        retry,
        skills: raw.skills.unwrap_or_default(),
        enable_skill_commands: raw.enable_skill_commands.unwrap_or(true),
        prompts: raw.prompts.unwrap_or_default(),
        default_project_trust,
        tui_mode,
    })
}

fn parse_thinking_level(key: &str, value: &str) -> Result<ThinkingLevel, AppError> {
    ThinkingLevel::parse(value).ok_or_else(|| {
        AppError::config(format!(
            "invalid {key} value '{value}'; expected one of {}",
            ThinkingLevel::names()
        ))
    })
}

fn warn_unknown_keys(object: &Map<String, Value>, diagnostics: &mut Diagnostics) {
    // Warn in key order so the messages do not depend on the JSON member order.
    for (key, value) in object.iter().collect::<std::collections::BTreeMap<_, _>>() {
        if IGNORED_KEYS.contains(&key.as_str()) {
            diagnostics.warn_once(format!("settings key '{key}' is ignored in this build"));
            continue;
        }

        if !KNOWN_KEYS.contains(&key.as_str()) {
            diagnostics.warn_once(format!("unknown settings key '{key}' is ignored"));
            continue;
        }

        let Some((_, allowed)) = NESTED_KEYS.iter().find(|(name, _)| name == key) else {
            continue;
        };
        let Some(nested) = value.as_object() else {
            continue;
        };
        for nested_key in nested.keys() {
            if !allowed.contains(&nested_key.as_str()) {
                diagnostics.warn_once(format!(
                    "unknown settings key '{key}.{nested_key}' is ignored"
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_json(value: Value) -> (Settings, Vec<String>) {
        let mut diagnostics = Diagnostics::new();
        let settings = parse(&value, &mut diagnostics).unwrap();
        (settings, diagnostics.messages().to_vec())
    }

    #[test]
    fn parses_model_selection_keys() {
        let (settings, warnings) = parse_json(json!({
            "defaultProvider": "openai",
            "defaultModel": "gpt-5.1",
            "defaultThinkingLevel": "high",
            "modelThinkingLevels": { "openai/gpt-5.1": "low", "other/x": null },
            "enabledModels": ["openai/*"],
            "defaultTools": ["read", "+bash"]
        }));

        assert_eq!(settings.default_provider.as_deref(), Some("openai"));
        assert_eq!(settings.default_model.as_deref(), Some("gpt-5.1"));
        assert_eq!(settings.default_thinking_level, Some(ThinkingLevel::High));
        assert_eq!(
            settings.model_thinking_levels.get("openai/gpt-5.1"),
            Some(&Some(ThinkingLevel::Low))
        );
        assert_eq!(settings.model_thinking_levels.get("other/x"), Some(&None));
        assert_eq!(settings.enabled_models, ["openai/*"]);
        // `defaultTools` stays as authored; selection semantics are applied in
        // the tools layer, after the user/project merge.
        assert_eq!(
            settings.default_tools,
            Some(vec!["read".to_string(), "+bash".to_string()])
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn parses_the_session_directory() {
        let (settings, warnings) = parse_json(json!({ "sessionDir": "/tmp/sessions" }));
        assert_eq!(settings.session_dir, Some(PathBuf::from("/tmp/sessions")));
        assert!(warnings.is_empty());

        let (settings, _) = parse_json(json!({ "sessionDir": "relative/sessions" }));
        assert_eq!(
            settings.session_dir,
            Some(PathBuf::from("relative/sessions"))
        );

        let (settings, _) = parse_json(json!({}));
        assert_eq!(settings.session_dir, None);
    }

    #[test]
    fn parses_shell_keys() {
        let (settings, warnings) = parse_json(json!({
            "shellPath": "/bin/zsh",
            "shellCommandPrefix": "set -e"
        }));

        assert_eq!(settings.shell_path.as_deref(), Some("/bin/zsh"));
        assert_eq!(settings.shell_command_prefix.as_deref(), Some("set -e"));
        assert!(warnings.is_empty());
    }

    #[test]
    fn parses_quiet_startup_values() {
        let (settings, warnings) = parse_json(json!({}));
        assert!(!settings.hide_thinking_block);
        assert_eq!(settings.quiet_startup, QuietStartup::False);
        assert!(warnings.is_empty());

        let (settings, _) = parse_json(json!({ "hideThinkingBlock": true }));
        assert!(settings.hide_thinking_block);

        for (value, expected) in [
            (json!(false), QuietStartup::False),
            (json!(true), QuietStartup::True),
            (json!("header"), QuietStartup::Header),
        ] {
            let (settings, warnings) = parse_json(json!({ "quietStartup": value }));
            assert_eq!(settings.quiet_startup, expected);
            assert!(warnings.is_empty());
        }
    }

    #[test]
    fn parses_tui_mode_with_fullscreen_as_the_default() {
        let (settings, warnings) = parse_json(json!({}));
        assert_eq!(settings.tui_mode, ViewportMode::Fullscreen);
        assert!(warnings.is_empty());

        for (value, expected) in [
            ("fullscreen", ViewportMode::Fullscreen),
            ("inline", ViewportMode::Inline),
            ("regular", ViewportMode::Inline),
        ] {
            let (settings, warnings) = parse_json(json!({ "tuiMode": value }));
            assert_eq!(settings.tui_mode, expected, "{value}");
            assert!(warnings.is_empty());
        }

        let mut diagnostics = Diagnostics::new();
        let err = parse(&json!({ "tuiMode": "split" }), &mut diagnostics).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("tuiMode"));
    }

    #[test]
    fn project_tui_mode_overrides_the_user_setting() {
        let agent = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(
            paths::settings_path(agent.path()),
            json!({ "tuiMode": "fullscreen" }).to_string(),
        )
        .unwrap();
        fs::create_dir_all(project.path().join(".pi")).unwrap();
        fs::write(
            project.path().join(".pi").join("settings.json"),
            json!({ "tuiMode": "regular" }).to_string(),
        )
        .unwrap();

        let mut diagnostics = Diagnostics::new();
        let settings =
            load_with_project(agent.path(), Some(project.path()), &mut diagnostics).unwrap();
        assert_eq!(settings.tui_mode, ViewportMode::Inline);
    }

    #[test]
    fn parses_compaction_settings_with_pi_defaults() {
        let (settings, warnings) = parse_json(json!({}));
        assert_eq!(
            settings.compaction,
            CompactionSettings {
                enabled: true,
                reserve_tokens: 16_384,
                keep_recent_tokens: 20_000,
            }
        );
        assert!(warnings.is_empty());

        let (settings, warnings) = parse_json(json!({
            "compaction": {
                "enabled": false,
                "reserveTokens": 4096,
                "keepRecentTokens": 8000
            }
        }));
        assert_eq!(
            settings.compaction,
            CompactionSettings {
                enabled: false,
                reserve_tokens: 4_096,
                keep_recent_tokens: 8_000,
            }
        );
        assert!(warnings.is_empty());

        // A partial object keeps the other defaults.
        let (settings, _) = parse_json(json!({ "compaction": { "reserveTokens": 1 } }));
        assert!(settings.compaction.enabled);
        assert_eq!(settings.compaction.reserve_tokens, 1);
        assert_eq!(settings.compaction.keep_recent_tokens, 20_000);
    }

    #[test]
    fn parses_retry_settings_with_pi_defaults() {
        let (settings, warnings) = parse_json(json!({}));
        assert_eq!(
            settings.retry,
            RetrySettings {
                enabled: true,
                max_retries: 3,
                base_delay_ms: 2_000,
                max_agent_delay_ms: 60_000,
            }
        );
        assert!(warnings.is_empty());

        let (settings, warnings) = parse_json(json!({
            "retry": {
                "enabled": false,
                "maxRetries": 7,
                "baseDelayMs": 125,
                "maxAgentDelayMs": 9000
            }
        }));
        assert_eq!(
            settings.retry,
            RetrySettings {
                enabled: false,
                max_retries: 7,
                base_delay_ms: 125,
                max_agent_delay_ms: 9_000,
            }
        );
        assert!(warnings.is_empty());

        // A partial object keeps the other defaults.
        let (settings, _) = parse_json(json!({ "retry": { "maxRetries": 1 } }));
        assert!(settings.retry.enabled);
        assert_eq!(settings.retry.max_retries, 1);
        assert_eq!(settings.retry.base_delay_ms, 2_000);
        assert_eq!(settings.retry.max_agent_delay_ms, 60_000);
    }

    #[test]
    fn unknown_retry_keys_warn_but_do_not_break_parsing() {
        let (settings, warnings) = parse_json(json!({
            "retry": { "enabled": true, "bogus": 2 }
        }));
        assert!(settings.retry.enabled);
        assert_eq!(warnings, ["unknown settings key 'retry.bogus' is ignored"]);
    }

    #[test]
    fn project_retry_settings_override_user_settings() {
        let agent = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(
            paths::settings_path(agent.path()),
            json!({ "retry": { "maxRetries": 5, "baseDelayMs": 100 } }).to_string(),
        )
        .unwrap();
        fs::create_dir_all(project.path().join(".pi")).unwrap();
        fs::write(
            project.path().join(".pi").join("settings.json"),
            json!({ "retry": { "maxRetries": 1 } }).to_string(),
        )
        .unwrap();

        let mut diagnostics = Diagnostics::new();
        let settings =
            load_with_project(agent.path(), Some(project.path()), &mut diagnostics).unwrap();
        assert_eq!(settings.retry.max_retries, 1);
        assert_eq!(settings.retry.base_delay_ms, 100);
        assert!(settings.retry.enabled);
    }

    #[test]
    fn invalid_compaction_values_are_config_errors() {
        let mut diagnostics = Diagnostics::new();
        let err = parse(
            &json!({ "compaction": { "reserveTokens": "lots" } }),
            &mut diagnostics,
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("settings.json"));
    }

    #[test]
    fn parses_skill_and_prompt_settings_with_command_completion_enabled_by_default() {
        let (settings, warnings) = parse_json(json!({}));
        assert!(settings.skills.is_empty());
        assert!(settings.prompts.is_empty());
        assert!(settings.enable_skill_commands);
        assert!(warnings.is_empty());

        let (settings, warnings) = parse_json(json!({
            "skills": ["skills/extra", "/abs/skill/SKILL.md"],
            "prompts": ["prompts/extra", "/abs/prompt.md"],
            "enableSkillCommands": false
        }));
        assert_eq!(settings.skills, ["skills/extra", "/abs/skill/SKILL.md"]);
        assert_eq!(settings.prompts, ["prompts/extra", "/abs/prompt.md"]);
        assert!(!settings.enable_skill_commands);
        assert!(warnings.is_empty());
    }

    #[test]
    fn invalid_quiet_startup_is_a_config_error() {
        let mut diagnostics = Diagnostics::new();
        let err = parse(&json!({ "quietStartup": "loud" }), &mut diagnostics).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("quietStartup"));
    }

    #[test]
    fn empty_document_yields_defaults() {
        let (settings, warnings) = parse_json(json!({}));
        assert_eq!(settings, Settings::default());
        assert!(warnings.is_empty());
    }

    #[test]
    fn unknown_keys_warn_once_even_across_parses() {
        let mut diagnostics = Diagnostics::new();
        let document = json!({ "nope": 1, "compaction": { "enabled": true, "bogus": 2 } });
        parse(&document, &mut diagnostics).unwrap();
        parse(&document, &mut diagnostics).unwrap();
        assert_eq!(
            diagnostics.messages(),
            [
                "unknown settings key 'compaction.bogus' is ignored",
                "unknown settings key 'nope' is ignored"
            ]
        );
    }

    #[test]
    fn recognized_but_ignored_keys_warn() {
        let (_, warnings) = parse_json(json!({ "theme": "dark", "packages": [] }));
        assert_eq!(
            warnings,
            [
                "settings key 'packages' is ignored in this build",
                "settings key 'theme' is ignored in this build"
            ]
        );
    }

    #[test]
    fn invalid_thinking_level_is_a_config_error() {
        let mut diagnostics = Diagnostics::new();
        let err = parse(
            &json!({ "defaultThinkingLevel": "ultra" }),
            &mut diagnostics,
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("expected one of off, minimal"));
    }

    #[test]
    fn non_object_document_is_a_config_error() {
        let mut diagnostics = Diagnostics::new();
        let err = parse(&json!([]), &mut diagnostics).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("JSON object"));
    }

    #[test]
    fn deep_merges_nested_objects_and_replaces_scalars() {
        let base = json!({
            "compaction": { "enabled": true, "reserveTokens": 16384 },
            "retry": { "maxRetries": 3 },
            "shellPath": "/bin/bash"
        });
        let overlay = json!({
            "compaction": { "reserveTokens": 4096 },
            "shellPath": "/bin/zsh"
        });

        assert_eq!(
            merge(base, overlay),
            json!({
                "compaction": { "enabled": true, "reserveTokens": 4096 },
                "retry": { "maxRetries": 3 },
                "shellPath": "/bin/zsh"
            })
        );
    }

    #[test]
    fn project_settings_cannot_override_user_only_keys() {
        let merged = merge_project(
            json!({ "defaultProjectTrust": "never", "defaultModel": "user-model" }),
            json!({ "defaultProjectTrust": "always", "defaultModel": "project-model" }),
        );
        assert_eq!(merged["defaultProjectTrust"], "never");
        assert_eq!(merged["defaultModel"], "project-model");
    }

    #[test]
    fn concatenates_resource_lists() {
        let merged = merge(
            json!({ "skills": ["a", "b"], "prompts": ["p"] }),
            json!({ "skills": ["b", "c"] }),
        );
        assert_eq!(
            merged,
            json!({ "skills": ["a", "b", "b", "c"], "prompts": ["p"] })
        );
    }

    #[test]
    fn pure_tool_names_replace_the_inherited_selection() {
        let merged = merge(
            json!({ "defaultTools": ["read", "bash", "edit", "write"] }),
            json!({ "defaultTools": ["read", "write"] }),
        );
        assert_eq!(merged, json!({ "defaultTools": ["read", "write"] }));
    }

    #[test]
    fn adjustment_only_tool_lists_modify_the_inherited_selection() {
        let merged = merge(
            json!({ "defaultTools": ["read", "bash", "edit", "write"] }),
            json!({ "defaultTools": ["-edit", "+grep"] }),
        );
        assert_eq!(
            merged,
            json!({ "defaultTools": ["read", "bash", "write", "grep"] })
        );
    }

    #[test]
    fn mixed_tool_lists_replace_then_adjust() {
        let merged = merge(
            json!({ "defaultTools": ["read", "bash"] }),
            json!({ "defaultTools": ["write", "-write", "+edit"] }),
        );
        assert_eq!(merged, json!({ "defaultTools": ["edit"] }));
    }

    #[test]
    fn missing_settings_file_uses_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut diagnostics = Diagnostics::new();
        let settings = load(dir.path(), &mut diagnostics).unwrap();
        assert_eq!(settings, Settings::default());
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn merges_project_settings_over_user_settings() {
        let agent = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(
            paths::settings_path(agent.path()),
            json!({ "defaultModel": "user-model", "defaultTools": ["read", "bash"] }).to_string(),
        )
        .unwrap();
        fs::create_dir_all(project.path().join(".pi")).unwrap();
        fs::write(
            project.path().join(".pi").join("settings.json"),
            json!({ "defaultModel": "project-model", "defaultTools": ["-bash", "+grep"] })
                .to_string(),
        )
        .unwrap();

        let mut diagnostics = Diagnostics::new();
        let settings =
            load_with_project(agent.path(), Some(project.path()), &mut diagnostics).unwrap();
        assert_eq!(settings.default_model.as_deref(), Some("project-model"));
        assert_eq!(
            settings.default_tools,
            Some(vec!["read".to_string(), "grep".to_string()])
        );
    }

    #[test]
    fn parses_default_project_trust_and_rejects_unknown_values() {
        let (settings, warnings) = parse_json(json!({}));
        assert_eq!(settings.default_project_trust, DefaultProjectTrust::Ask);
        assert!(warnings.is_empty());

        for (value, expected) in [
            ("ask", DefaultProjectTrust::Ask),
            ("always", DefaultProjectTrust::Always),
            ("never", DefaultProjectTrust::Never),
        ] {
            let (settings, warnings) = parse_json(json!({ "defaultProjectTrust": value }));
            assert_eq!(settings.default_project_trust, expected);
            assert!(warnings.is_empty());
        }

        let mut diagnostics = Diagnostics::new();
        let err = parse(
            &json!({ "defaultProjectTrust": "sometimes" }),
            &mut diagnostics,
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("defaultProjectTrust"));
    }

    #[test]
    fn project_settings_cannot_override_default_project_trust() {
        let agent = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(
            paths::settings_path(agent.path()),
            json!({ "defaultProjectTrust": "never" }).to_string(),
        )
        .unwrap();
        fs::create_dir_all(project.path().join(".pi")).unwrap();
        fs::write(
            project.path().join(".pi").join("settings.json"),
            json!({ "defaultProjectTrust": "always", "defaultModel": "project-model" }).to_string(),
        )
        .unwrap();

        let mut diagnostics = Diagnostics::new();
        let settings =
            load_with_project(agent.path(), Some(project.path()), &mut diagnostics).unwrap();
        assert_eq!(
            settings.default_project_trust,
            DefaultProjectTrust::Never,
            "the user-level value wins"
        );
        assert_eq!(settings.default_model.as_deref(), Some("project-model"));
    }

    #[test]
    fn project_session_dir_is_read_before_trust_without_parsing_the_rest() {
        let project = tempfile::tempdir().unwrap();
        assert_eq!(read_project_session_dir(project.path()), None);

        fs::create_dir_all(project.path().join(".pi")).unwrap();
        fs::write(
            project.path().join(".pi").join("settings.json"),
            json!({ "sessionDir": "/custom/sessions", "defaultModel": "ignored" }).to_string(),
        )
        .unwrap();
        assert_eq!(
            read_project_session_dir(project.path()),
            Some(PathBuf::from("/custom/sessions"))
        );

        // Malformed or non-string values are ignored by the early read; a
        // trusted run still reports the real parse error later.
        fs::write(project.path().join(".pi").join("settings.json"), "{ nope").unwrap();
        assert_eq!(read_project_session_dir(project.path()), None);
        fs::write(
            project.path().join(".pi").join("settings.json"),
            json!({ "sessionDir": 42 }).to_string(),
        )
        .unwrap();
        assert_eq!(read_project_session_dir(project.path()), None);
    }

    #[test]
    fn invalid_settings_json_is_a_config_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(paths::settings_path(dir.path()), "{ nope").unwrap();
        let mut diagnostics = Diagnostics::new();
        let err = load(dir.path(), &mut diagnostics).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("settings.json"));
    }
}
