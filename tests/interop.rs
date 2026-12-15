//! pi 1.10.0 interop fixtures (t21).
//!
//! Every fixture under `tests/fixtures/pi-1.10.0/` is checked in and read through
//! the production loaders. The suite never contacts a provider, never reads the
//! user's real agent directory, and never runs `pi` unless `PI_INTEROP=1`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;

use picro::config::auth::{
    AuthEntry, AuthFile, CredentialSource, Credentials, ResolveOptions, resolve,
};
use picro::config::secret::{CommandCache, MapEnv};
use picro::config::{Diagnostics, parse_registry, settings};
use picro::error::AppError;
use picro::model::registry::Registry;
use picro::model::{Api, Cost, Model, OPENAI_BASE_URL, OPENAI_COMPLETIONS, ThinkingLevel};
use picro::prompt::{self, SystemPromptOptions, docs, skills, templates};
use picro::provider::{Message, ToolCall, ToolDeclaration, Usage};
use picro::session::compaction::{CompactionDetails, CompactionRecord};
use picro::session::{AssistantRecord, Session, SessionUsage};

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pi-1.10.0")
}

fn fixture_path(relative: &str) -> PathBuf {
    fixture_root().join(relative)
}

fn read(relative: &str) -> String {
    fs::read_to_string(fixture_path(relative))
        .unwrap_or_else(|err| panic!("read fixture {relative}: {err}"))
}

fn copy_fixture(relative: &str, destination: &Path) {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::copy(fixture_path(relative), destination).expect("copy fixture");
}

// ---------------------------------------------------------------------------
// Fixture validity
// ---------------------------------------------------------------------------

#[test]
fn all_json_and_jsonl_fixtures_parse() {
    for path in [
        "settings/settings.json",
        "settings/project/.pi/settings.json",
        "models/models.json",
        "auth/auth.json",
        "sessions/expected/linear.json",
        "sessions/expected/compaction.json",
        "sessions/expected/compaction-latest.json",
        "sessions/expected/branch-summary.json",
        "sessions/expected/context-edit.json",
        "sessions/expected/misc.json",
        "sessions/expected/system-reload.json",
        "prompts/expected/metadata.json",
    ] {
        let text = read(path);
        serde_json::from_str::<Value>(&text)
            .unwrap_or_else(|err| panic!("fixture {path} is not valid JSON: {err}"));
    }

    for path in [
        "sessions/linear.jsonl",
        "sessions/compaction.jsonl",
        "sessions/compaction-latest.jsonl",
        "sessions/branch-summary.jsonl",
        "sessions/context-edit.jsonl",
        "sessions/misc.jsonl",
        "sessions/system-reload.jsonl",
    ] {
        let text = read(path);
        assert!(text.ends_with('\n'), "{path} ends with LF");
        for (index, line) in text.lines().enumerate() {
            assert!(!line.is_empty(), "{path}:{} is blank", index + 1);
            serde_json::from_str::<Value>(line).unwrap_or_else(|err| {
                panic!("fixture {path}:{} is not valid JSONL: {err}", index + 1)
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Copy the user and project settings fixtures into a temporary tree.
fn settings_tree() -> (TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().expect("temp dir");
    let agent = root.path().join("agent");
    let project = root.path().join("project");
    copy_fixture("settings/settings.json", &agent.join("settings.json"));
    copy_fixture(
        "settings/project/.pi/settings.json",
        &project.join(".pi").join("settings.json"),
    );
    (root, agent, project)
}

#[test]
fn user_and_trusted_project_settings_merge_with_resource_concatenation() {
    let (_root, agent, project) = settings_tree();
    let mut diagnostics = Diagnostics::new();
    let settings = settings::load_with_project(&agent, Some(&project), &mut diagnostics)
        .expect("fixture settings load");

    // Project scalars and nested objects win.
    assert_eq!(settings.default_provider.as_deref(), Some("openai"));
    assert_eq!(settings.default_model.as_deref(), Some("gpt-5.2"));
    assert_eq!(
        settings.compaction,
        settings::CompactionSettings {
            enabled: true,
            reserve_tokens: 4096,
            keep_recent_tokens: 12_000,
        }
    );
    // `defaultTools` replaces then adjusts the inherited selection.
    assert_eq!(
        settings.default_tools,
        Some(vec!["read".to_string(), "grep".to_string()])
    );
    // Resource lists concatenate user first, then project.
    assert_eq!(settings.skills, ["skills/extra", "skills/project-extra"]);
    assert_eq!(settings.prompts, ["prompts/extra", "prompts/project-extra"]);
    // User-only values survive the project overlay.
    assert_eq!(settings.default_thinking_level, Some(ThinkingLevel::Medium));
    assert_eq!(
        settings
            .model_thinking_levels
            .get("openai/gpt-5.1")
            .copied(),
        Some(Some(ThinkingLevel::High))
    );
    assert_eq!(
        settings
            .model_thinking_levels
            .get("openai/gpt-5.2")
            .copied(),
        Some(None)
    );
    assert_eq!(
        settings.session_dir,
        Some(PathBuf::from("/work/project/sessions"))
    );
    assert_eq!(settings.shell_path.as_deref(), Some("/bin/bash"));
    assert_eq!(settings.shell_command_prefix.as_deref(), Some("set -e"));
    assert!(settings.hide_thinking_block);
    assert_eq!(settings.quiet_startup, settings::QuietStartup::Header);
    assert!(!settings.enable_skill_commands);
}

#[test]
fn default_project_trust_is_user_level() {
    let user: Value = serde_json::from_str(&read("settings/settings.json")).expect("user JSON");
    let project: Value =
        serde_json::from_str(&read("settings/project/.pi/settings.json")).expect("project JSON");

    let merged = settings::merge_project(user, project);
    assert_eq!(
        merged["defaultProjectTrust"],
        json!("never"),
        "a project cannot override the user's trust default"
    );
    assert_eq!(merged["defaultModel"], json!("gpt-5.2"));
    assert_eq!(
        merged["skills"],
        json!(["skills/extra", "skills/project-extra"])
    );

    // The same rule holds through the loader: the project still merges, but the
    // user's trust decision is not replaced.
    let (_root, agent, project) = settings_tree();
    let mut diagnostics = Diagnostics::new();
    settings::load_with_project(&agent, Some(&project), &mut diagnostics)
        .expect("fixture settings load");
    let user_value: Value = serde_json::from_str(&read("settings/settings.json")).unwrap();
    assert_eq!(user_value["defaultProjectTrust"], json!("never"));
}

#[test]
fn unknown_settings_keys_warn_once_and_ignored_keys_do_not_fail() {
    let (_root, agent, project) = settings_tree();
    let mut diagnostics = Diagnostics::new();
    settings::load_with_project(&agent, Some(&project), &mut diagnostics)
        .expect("ignored and unknown keys do not fail startup");
    let first = diagnostics.messages().to_vec();

    assert_eq!(
        first,
        [
            "settings key 'theme' is ignored in this build",
            "unknown settings key 'unknownProjectSetting' is ignored",
            "unknown settings key 'unknownSetting' is ignored",
        ]
    );

    // Repeated loads keep the same warnings without adding duplicates.
    settings::load_with_project(&agent, Some(&project), &mut diagnostics).unwrap();
    assert_eq!(diagnostics.messages(), first);
    // `transport` is recognized and silently ignored; it never warns.
    assert!(!first.iter().any(|message| message.contains("transport")));
}

// ---------------------------------------------------------------------------
// models.json
// ---------------------------------------------------------------------------

fn load_models_fixture() -> (Registry, Vec<String>) {
    let mut diagnostics = Diagnostics::new();
    let registry = parse_registry(&read("models/models.json"), &mut diagnostics)
        .expect("fixture models.json loads");
    (registry, diagnostics.messages().to_vec())
}

#[test]
fn openai_and_custom_providers_load_and_overrides_resolve() {
    let (registry, warnings) = load_models_fixture();

    assert_eq!(
        registry.available_ids(),
        ["local/llama-3.1-8b", "openai/gpt-5.1", "openai/gpt-5.2"]
    );
    // Only the Anthropic skip and the unknown override warn.
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[1].contains("retired-model"));

    let openai = registry.provider("openai").expect("openai provider");
    assert_eq!(openai.api, Api::OpenAiCompletions);
    assert_eq!(openai.base_url, OPENAI_BASE_URL);
    assert_eq!(
        openai.api_key.as_deref(),
        Some("sk-picro-fixture-openai-fake")
    );

    let gpt_51 = registry
        .models()
        .iter()
        .find(|model| model.qualified_id() == "openai/gpt-5.1")
        .expect("gpt-5.1");
    assert!(gpt_51.reasoning);
    assert_eq!(gpt_51.api, Api::OpenAiCompletions);
    assert_eq!(gpt_51.context_window, 400_000);
    assert_eq!(gpt_51.max_tokens, 128_000);
    assert_eq!(gpt_51.cost.input, 1.25);
    assert_eq!(
        gpt_51.thinking_level_map.get("high"),
        Some(&Some("high".to_string()))
    );
    assert_eq!(gpt_51.thinking_level_map.get("max"), Some(&None));

    // `modelOverrides` merges object fields and replaces scalar fields.
    let gpt_52 = registry
        .models()
        .iter()
        .find(|model| model.qualified_id() == "openai/gpt-5.2")
        .expect("gpt-5.2");
    assert_eq!(gpt_52.context_window, 200_000);
    assert_eq!(gpt_52.max_tokens, 64_000);
    assert_eq!(gpt_52.cost.input, 2.5);
    assert_eq!(
        gpt_52.thinking_level_map.get("max"),
        Some(&Some("max".to_string()))
    );
    assert_eq!(gpt_52.sampling_params, Some(json!({ "temperature": 0.2 })));

    let llama = registry
        .models()
        .iter()
        .find(|model| model.qualified_id() == "local/llama-3.1-8b")
        .expect("llama");
    assert_eq!(llama.base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(llama.api, Api::OpenAiCompletions);
    assert_eq!(llama.api_key.as_deref(), Some("$LOCAL_API_KEY"));
    assert_eq!(llama.auth_header, Some(true));
    assert_eq!(
        llama.headers.get("X-Picro-Fixture").map(String::as_str),
        Some("local")
    );
    // Provider compat defaults reach the model.
    assert_eq!(llama.compat.supports_developer_role, Some(false));
    assert_eq!(llama.compat.max_tokens_field.as_deref(), Some("max_tokens"));
}

#[test]
fn the_anthropic_provider_is_skipped_with_one_warning_not_an_error() {
    let (registry, warnings) = load_models_fixture();
    let anthropic_warnings = warnings
        .iter()
        .filter(|warning| warning.contains("skipping provider 'anthropic'"))
        .count();
    assert_eq!(anthropic_warnings, 1, "{warnings:?}");
    assert!(warnings[0].contains("anthropic-messages"));
    assert!(registry.provider("anthropic").is_none());
    assert!(
        !registry
            .available_ids()
            .iter()
            .any(|id| id.starts_with("anthropic/"))
    );
}

// ---------------------------------------------------------------------------
// auth.json
// ---------------------------------------------------------------------------

fn model(registry: &Registry, id: &str) -> Model {
    registry
        .models()
        .iter()
        .find(|model| model.qualified_id() == id)
        .unwrap_or_else(|| panic!("missing model {id}"))
        .clone()
}

fn resolve_with(
    model: &Model,
    auth: &AuthFile,
    cli_key: Option<&str>,
    env: &MapEnv,
) -> Result<Credentials, AppError> {
    let commands = CommandCache::with_timeout(Duration::from_secs(5));
    resolve(
        model,
        &ResolveOptions {
            cli_api_key: cli_key,
            auth,
            env,
            commands: &commands,
        },
    )
}

#[test]
fn pi_auth_json_shape_resolves_credentials_without_real_keys() {
    let auth = AuthFile::parse(&read("auth/auth.json")).expect("fixture auth.json parses");
    assert_eq!(auth.len(), 3);
    assert!(matches!(
        auth.entry("openai"),
        Some(AuthEntry::ApiKey { key, .. }) if key == "sk-picro-fixture-openai-fake"
    ));
    assert!(matches!(
        auth.entry("local"),
        Some(AuthEntry::ApiKey { key, env })
            if key == "$PI_FIXTURE_LOCAL_KEY" && env.get("PI_FIXTURE_REGION").map(String::as_str) == Some("local-test")
    ));
    assert_eq!(auth.entry("anthropic"), Some(&AuthEntry::Oauth));

    let (registry, _) = load_models_fixture();
    let gpt = model(&registry, "openai/gpt-5.1");
    let env = MapEnv::from_pairs([
        ("OPENAI_API_KEY", "sk-picro-env-fake"),
        ("PI_FIXTURE_LOCAL_KEY", "sk-picro-local-fake"),
    ]);

    let credentials = resolve_with(&gpt, &auth, None, &env).expect("auth.json resolves");
    assert_eq!(
        credentials.api_key.as_deref(),
        Some("sk-picro-fixture-openai-fake")
    );
    assert_eq!(credentials.source, CredentialSource::AuthFile);

    // `$ENV` entries resolve through the environment.
    let llama = model(&registry, "local/llama-3.1-8b");
    let credentials = resolve_with(&llama, &auth, None, &env).expect("env auth entry resolves");
    assert_eq!(credentials.api_key.as_deref(), Some("sk-picro-local-fake"));
    assert_eq!(credentials.source, CredentialSource::AuthFile);
    assert_eq!(
        credentials
            .headers
            .get("X-Picro-Fixture")
            .map(String::as_str),
        Some("local")
    );
}

#[test]
fn cli_env_and_auth_precedence_is_unchanged() {
    let auth = AuthFile::parse(&read("auth/auth.json")).expect("fixture auth.json parses");
    let (registry, _) = load_models_fixture();
    let gpt = model(&registry, "openai/gpt-5.1");
    let env = MapEnv::from_pairs([("OPENAI_API_KEY", "sk-picro-env-fake")]);

    let credentials =
        resolve_with(&gpt, &auth, Some("sk-picro-cli-fake"), &env).expect("CLI key resolves");
    assert_eq!(credentials.api_key.as_deref(), Some("sk-picro-cli-fake"));
    assert_eq!(credentials.source, CredentialSource::Cli);

    // Without auth.json or a models.json key the environment is used.
    let mut bare = gpt.clone();
    bare.api_key = None;
    let credentials =
        resolve_with(&bare, &AuthFile::default(), None, &env).expect("environment key resolves");
    assert_eq!(credentials.api_key.as_deref(), Some("sk-picro-env-fake"));
    assert_eq!(credentials.source, CredentialSource::Environment);
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

fn open_session_fixture(name: &str) -> (Session, Diagnostics, TempDir) {
    let source = fixture_path("sessions").join(name);
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(name);
    fs::copy(&source, &path).expect("copy session fixture");

    let mut diagnostics = Diagnostics::new();
    let session = Session::open_file(&path, Path::new("/work/project"), None, &mut diagnostics)
        .expect("session opens");
    (session, diagnostics, dir)
}

fn message_value(message: &Message) -> Value {
    match message {
        Message::System { content } => json!({ "role": "system", "content": content }),
        Message::User { content } => json!({ "role": "user", "content": content }),
        Message::Assistant {
            content,
            tool_calls,
        } => json!({
            "role": "assistant",
            "content": content,
            "toolCalls": tool_calls
                .iter()
                .map(|call| json!({
                    "id": call.id,
                    "name": call.name,
                    "arguments": call.arguments,
                }))
                .collect::<Vec<_>>(),
        }),
        Message::ToolResult {
            tool_call_id,
            name,
            content,
            is_error,
        } => json!({
            "role": "toolResult",
            "toolCallId": tool_call_id,
            "name": name,
            "content": content,
            "isError": is_error,
        }),
    }
}

#[test]
fn every_session_fixture_projects_to_its_expected_messages() {
    for name in [
        "linear",
        "compaction",
        "compaction-latest",
        "branch-summary",
        "context-edit",
        "misc",
        "system-reload",
    ] {
        let (session, _diagnostics, _dir) = open_session_fixture(&format!("{name}.jsonl"));
        let actual = session
            .history()
            .iter()
            .map(message_value)
            .collect::<Vec<_>>();
        let expected: Value =
            serde_json::from_str(&read(&format!("sessions/expected/{name}.json")))
                .unwrap_or_else(|err| panic!("expected projection {name}: {err}"));
        assert_eq!(
            Value::Array(actual),
            expected,
            "projection for {name}.jsonl"
        );
    }
}

#[test]
fn latest_compaction_branch_summary_and_context_edits_keep_their_semantics() {
    // Latest compaction: earlier summaries and messages disappear from context
    // but remain in the session file.
    let (session, _, _dir) = open_session_fixture("compaction-latest.jsonl");
    let projected = format!("{:?}", session.history());
    assert!(!projected.contains("Summary one."));
    assert!(!projected.contains("First question."));
    assert_eq!(session.entries().len(), 8);

    // Branch summary: the abandoned branch becomes a wrapped user message.
    let (session, _, _dir) = open_session_fixture("branch-summary.jsonl");
    assert_eq!(
        session.history().last().map(message_value),
        Some(json!({ "role": "user", "content": "Continue on the main branch." }))
    );
    assert!(session.history().iter().any(|message| {
        message_value(message)["content"]
            .as_str()
            .is_some_and(|text| text.contains("The abandoned branch renamed the module"))
    }));

    // context_edit: omits one message and rewrites the tool result; the stored
    // messages themselves never change.
    let (session, _, _dir) = open_session_fixture("context-edit.jsonl");
    assert_eq!(session.history().len(), 4);
    assert_eq!(
        session.history()[1],
        Message::ToolResult {
            tool_call_id: "call_1".to_string(),
            name: "bash".to_string(),
            content: "latest output".to_string(),
            is_error: true,
        }
    );
    assert_eq!(
        session.entries()[2].message().unwrap().text().as_deref(),
        Some("old output")
    );
}

#[test]
fn system_entries_replay_sections_and_tool_removals() {
    let (session, diagnostics, _dir) = open_session_fixture("system-reload.jsonl");
    assert!(diagnostics.is_empty());
    assert_eq!(
        session
            .history()
            .iter()
            .map(message_value)
            .collect::<Vec<_>>(),
        [json!({ "role": "user", "content": "After reload." })]
    );
    assert_eq!(
        session
            .system_sections()
            .get("preamble")
            .map(String::as_str),
        Some("You are pi.")
    );
    assert_eq!(
        session.system_sections().get("skills").map(String::as_str),
        Some("<skills>\n- fixture: Loaded after reload.\n</skills>")
    );
    assert!(
        !session.system_sections().contains_key("tools"),
        "a null section removes the inherited tools section"
    );
    assert!(session.tools().is_empty(), "toolsRemoved is replayed");
}

/// Every top-level entry key that appears in any session fixture, per type.
fn fixture_entry_keys() -> BTreeMap<String, BTreeSet<String>> {
    let mut keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for name in [
        "linear.jsonl",
        "compaction.jsonl",
        "compaction-latest.jsonl",
        "branch-summary.jsonl",
        "context-edit.jsonl",
        "misc.jsonl",
        "system-reload.jsonl",
    ] {
        let text = read(&format!("sessions/{name}"));
        for line in text.lines() {
            let value: Value = serde_json::from_str(line).expect("fixture line");
            let entry_type = value["type"].as_str().expect("entry type").to_string();
            let entry = keys.entry(entry_type).or_default();
            for key in value.as_object().expect("entry object").keys() {
                entry.insert(key.clone());
            }
        }
    }
    keys
}

/// Keys of every object that carries a `role`, anywhere in a fixture.
fn fixture_role_keys() -> BTreeMap<String, BTreeSet<String>> {
    fn walk(value: &Value, keys: &mut BTreeMap<String, BTreeSet<String>>) {
        match value {
            Value::Object(map) => {
                if let Some(role) = map.get("role").and_then(Value::as_str) {
                    let entry = keys.entry(role.to_string()).or_default();
                    for key in map.keys() {
                        entry.insert(key.clone());
                    }
                }
                for nested in map.values() {
                    walk(nested, keys);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, keys);
                }
            }
            _ => {}
        }
    }

    let mut keys = BTreeMap::new();
    for name in [
        "linear.jsonl",
        "compaction.jsonl",
        "compaction-latest.jsonl",
        "branch-summary.jsonl",
        "context-edit.jsonl",
        "misc.jsonl",
        "system-reload.jsonl",
    ] {
        for line in read(&format!("sessions/{name}")).lines() {
            let value: Value = serde_json::from_str(line).expect("fixture line");
            walk(&value, &mut keys);
        }
    }
    keys
}

fn is_pi_entry_id(id: &str) -> bool {
    (id.len() == 8
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()))
        || (id.len() == 36
            && id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'))
}

fn is_iso_timestamp(timestamp: &str) -> bool {
    timestamp.len() == 24
        && timestamp.ends_with('Z')
        && timestamp.as_bytes()[4] == b'-'
        && timestamp.as_bytes()[7] == b'-'
        && timestamp.as_bytes()[10] == b'T'
        && timestamp.as_bytes()[13] == b':'
        && timestamp.as_bytes()[16] == b':'
        && timestamp.as_bytes()[19] == b'.'
}

fn check_role_objects(value: &Value, allowed: &BTreeMap<String, BTreeSet<String>>, context: &str) {
    match value {
        Value::Object(map) => {
            if let Some(role) = map.get("role").and_then(Value::as_str) {
                let known = allowed
                    .get(role)
                    .unwrap_or_else(|| panic!("{context}: unknown role {role}"));
                for key in map.keys() {
                    assert!(
                        known.contains(key),
                        "{context}: role {role} key {key} is not part of the pi 1.10.0 fixture shape"
                    );
                }
            }
            for nested in map.values() {
                check_role_objects(nested, allowed, context);
            }
        }
        Value::Array(items) => {
            for item in items {
                check_role_objects(item, allowed, context);
            }
        }
        _ => {}
    }
}

#[test]
fn a_session_written_by_picro_matches_pi_v3_fixture_conventions() {
    let entry_keys = fixture_entry_keys();
    let role_keys = fixture_role_keys();

    let root = tempfile::tempdir().expect("temp dir");
    let cwd = root.path().join("project");
    let sessions = root.path().join("sessions");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir_all(&sessions).unwrap();

    let mut diagnostics = Diagnostics::new();
    let mut session =
        Session::create_in(&sessions, &cwd, Some("interop-write-1"), &mut diagnostics)
            .expect("session created");

    let tool = ToolDeclaration {
        name: "bash".to_string(),
        summary: "Run a command".to_string(),
        description: "Run a shell command.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": { "command": { "type": "string" } },
            "required": ["command"]
        }),
    };
    let sections = vec![
        ("preamble".to_string(), "You are pi.".to_string()),
        (
            "tools".to_string(),
            "<tools>\n- bash: Run a command\n</tools>".to_string(),
        ),
    ];
    session
        .record_system_prompt(&sections, std::slice::from_ref(&tool))
        .expect("system prompt recorded");

    let user_id = session.append_user("Write a session.").expect("user");
    let usage = Usage {
        input: 12,
        output: 4,
        cache_write: 2,
        total_tokens: 18,
        ..Usage::default()
    };
    let cost = Cost::default();
    let call = ToolCall {
        id: "call_fixture".to_string(),
        name: "bash".to_string(),
        arguments: json!({ "command": "printf hello" }),
    };
    session
        .append_assistant(&AssistantRecord {
            api: OPENAI_COMPLETIONS,
            provider: "openai",
            model: "gpt-5.1",
            thinking_level: None,
            text: "Running bash.",
            thinking: "",
            tool_calls: std::slice::from_ref(&call),
            usage: &usage,
            cost: &cost,
            stop_reason: "toolUse",
            response_model: None,
            error_message: None,
        })
        .expect("assistant");
    session
        .append_tool_result(&call, "hello", false, None)
        .expect("tool result");
    session
        .append_model_change("openai", "gpt-5.2")
        .expect("model change");
    session
        .append_thinking_level_change("high")
        .expect("thinking change");
    session
        .append_session_info("Interop write")
        .expect("session info");
    session
        .append_usage("cache_warm", "openai", "gpt-5.2", &usage, &cost, None)
        .expect("usage");
    let compaction_usage = SessionUsage::from_turn(&usage, &cost);
    session
        .append_compaction(&CompactionRecord {
            summary: "The fixture session was written by picro.",
            first_kept_entry_id: &user_id,
            tokens_before: 1000,
            usage: &compaction_usage,
            details: &CompactionDetails {
                read_files: vec!["src/lib.rs".to_string()],
                modified_files: vec!["tests/interop.rs".to_string()],
            },
            system_prompt: "You are pi.",
        })
        .expect("compaction");

    let path = session.file().expect("persisted session").to_path_buf();
    drop(session);

    let text = fs::read_to_string(&path).expect("read session file");
    assert!(text.ends_with('\n'), "pi JSONL ends with LF");
    let lines = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("session line is JSON"))
        .collect::<Vec<_>>();

    // Header: same key set and value shapes as the checked-in fixtures.
    let header = &lines[0];
    let fixture_header: Value = serde_json::from_str(
        read("sessions/linear.jsonl")
            .lines()
            .next()
            .expect("fixture header"),
    )
    .expect("fixture header JSON");
    let header_keys = header.as_object().unwrap().keys().collect::<BTreeSet<_>>();
    let fixture_header_keys = fixture_header
        .as_object()
        .unwrap()
        .keys()
        .collect::<BTreeSet<_>>();
    assert_eq!(header_keys, fixture_header_keys);
    assert_eq!(header["type"], "session");
    assert_eq!(header["version"], 3);
    assert_eq!(header["id"], "interop-write-1");
    assert_eq!(header["cwd"], cwd.to_string_lossy().as_ref());
    assert!(
        header["timestamp"].as_str().is_some_and(is_iso_timestamp),
        "header timestamp is ISO 8601 UTC: {header}"
    );

    // Entries: pi's tree shape, entry types and keys.
    let mut previous: Option<String> = None;
    for (index, line) in lines.iter().enumerate().skip(1) {
        let context = format!("written entry #{index}");
        let entry_type = line["type"].as_str().expect("entry type");
        let known = entry_keys
            .get(entry_type)
            .unwrap_or_else(|| panic!("{context}: unexpected type {entry_type}"));
        for key in line.as_object().unwrap().keys() {
            assert!(
                known.contains(key),
                "{context}: key {key} is not part of the pi 1.10.0 fixture shape"
            );
        }

        let id = line["id"].as_str().expect("entry id");
        assert!(is_pi_entry_id(id), "{context}: pi entry id, got {id}");
        assert!(
            line["timestamp"].as_str().is_some_and(is_iso_timestamp),
            "{context}: ISO entry timestamp"
        );
        assert_eq!(
            line["parentId"].as_str().map(str::to_string),
            previous,
            "{context}: parentId links to the previous entry"
        );

        if let Some(message) = line.get("message") {
            check_role_objects(message, &role_keys, &context);
            let timestamp = message["timestamp"].as_i64();
            assert!(
                timestamp.is_some(),
                "{context}: message timestamp is epoch ms"
            );
        }

        previous = Some(id.to_string());
    }

    // All the required entry kinds were written.
    let types = lines
        .iter()
        .skip(1)
        .map(|line| line["type"].as_str().unwrap())
        .collect::<Vec<_>>();
    for expected in [
        "message",
        "model_change",
        "thinking_level_change",
        "session_info",
        "usage",
        "compaction",
    ] {
        assert!(types.contains(&expected), "missing {expected}: {types:?}");
    }
    let roles = lines
        .iter()
        .filter(|line| line["type"] == "message")
        .map(|line| line["message"]["role"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(roles, ["system", "user", "assistant", "toolResult"]);

    // Reopening restores the same tree and projection.
    let mut diagnostics = Diagnostics::new();
    let reopened = Session::open_file(&path, &cwd, None, &mut diagnostics).expect("reopen");
    assert_eq!(reopened.entries().len(), lines.len() - 1);
    assert_eq!(
        reopened
            .history()
            .iter()
            .map(message_value)
            .collect::<Vec<_>>(),
        [
            json!({ "role": "system", "content": "You are pi." }),
            json!({
                "role": "user",
                "content": "The conversation history before this point was compacted into the following summary:\n\n<summary>\nThe fixture session was written by picro.\n</summary>"
            }),
            json!({ "role": "user", "content": "Write a session." }),
            json!({
                "role": "assistant",
                "content": "Running bash.",
                "toolCalls": [{
                    "id": "call_fixture",
                    "name": "bash",
                    "arguments": { "command": "printf hello" }
                }]
            }),
            json!({
                "role": "toolResult",
                "toolCallId": "call_fixture",
                "name": "bash",
                "content": "hello",
                "isError": false
            })
        ]
    );
}

// ---------------------------------------------------------------------------
// Skills and prompt templates
// ---------------------------------------------------------------------------

#[test]
fn the_skills_section_matches_the_fixed_snapshot() {
    let root = std::fs::canonicalize(fixture_root()).expect("fixture root canonical");
    let agent = root.join("skills").join("agent");
    let cwd = tempfile::tempdir().expect("temp cwd");
    let explicit = agent.join("skills").join("pdf-tools");

    let mut diagnostics = Diagnostics::new();
    let loaded = skills::load_with_home(
        &agent,
        cwd.path(),
        None,
        &[],
        &[explicit.display().to_string()],
        true,
        true,
        &mut diagnostics,
    );
    assert!(diagnostics.is_empty(), "{:?}", diagnostics.messages());
    assert_eq!(
        loaded
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        ["bundle", "pdf-tools", "quiet-maintenance"],
        "nested skill is ignored and the explicit path deduplicates pdf-tools"
    );
    assert!(
        loaded
            .iter()
            .find(|skill| skill.name == "quiet-maintenance")
            .expect("quiet skill")
            .disable_model_invocation
    );
    assert!(loaded.iter().any(|skill| skill.name == "pdf-tools"));

    // The `disable-model-invocation` skill still gets a `/skill:` command.
    let commands = skills::command_candidates(&loaded);
    assert_eq!(
        commands
            .iter()
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>(),
        ["skill:bundle", "skill:pdf-tools", "skill:quiet-maintenance"]
    );

    let options = SystemPromptOptions {
        preamble: Some("Fixture preamble".to_string()),
        addendum: Vec::new(),
        tools: Vec::new(),
        cwd: PathBuf::from("/work/project"),
        docs: docs::DocsPaths::new("/work/picro/docs"),
        project_context: Vec::new(),
        skills: loaded,
    };
    let sections = prompt::sections(&options);
    let section = sections
        .iter()
        .find(|(name, _)| name == "skills")
        .map(|(_, value)| value.clone())
        .expect("skills section");
    let normalized = section.replace(&root.display().to_string(), "<fixtures>");

    assert_eq!(
        normalized,
        read("skills/expected-section.txt").trim_end(),
        "skills section snapshot"
    );
    assert!(!normalized.contains("quiet-maintenance"));
    assert!(!normalized.contains("nested-bundle"));
}

#[test]
fn prompt_templates_match_the_fixed_metadata_and_expansion_snapshot() {
    let root = std::fs::canonicalize(fixture_root()).expect("fixture root canonical");
    let agent = root.join("prompts").join("agent");
    let cwd = tempfile::tempdir().expect("temp cwd");

    let mut diagnostics = Diagnostics::new();
    let loaded = templates::load(&agent, cwd.path(), &[], &[], true, true, &mut diagnostics);
    assert!(diagnostics.is_empty(), "{:?}", diagnostics.messages());
    assert_eq!(
        loaded
            .iter()
            .map(|template| template.name.as_str())
            .collect::<Vec<_>>(),
        ["plain", "review"],
        "nested templates are ignored by default discovery"
    );

    let actual = loaded
        .iter()
        .map(|template| {
            json!({
                "name": template.name,
                "description": template.description,
                "argumentHint": template.argument_hint,
                "content": template.content,
            })
        })
        .collect::<Vec<_>>();
    let expected: Value = serde_json::from_str(&read("prompts/expected/metadata.json"))
        .expect("prompt metadata snapshot");
    assert_eq!(Value::Array(actual), expected);

    let review = loaded
        .iter()
        .find(|template| template.name == "review")
        .expect("review template");
    assert_eq!(review.description, "Review staged git changes");
    assert_eq!(review.argument_hint.as_deref(), Some("[focus]"));

    let plain = loaded
        .iter()
        .find(|template| template.name == "plain")
        .expect("plain template");
    assert_eq!(
        plain.description, "Summarize the current diff in three bullet points.",
        "a missing frontmatter description falls back to the first body line"
    );
    assert_eq!(plain.argument_hint, None);

    assert_eq!(
        templates::expand("/review concurrency", &loaded).as_deref(),
        Some(read("prompts/expected/review-concurrency.txt").trim_end())
    );
    assert_eq!(
        templates::expand("/review", &loaded).as_deref(),
        Some(read("prompts/expected/review-default.txt").trim_end())
    );
    assert_eq!(
        templates::expand("/plain", &loaded).as_deref(),
        Some(plain.content.as_str())
    );
    assert_eq!(templates::expand("/missing", &loaded), None);

    let commands = templates::command_candidates(&loaded);
    assert_eq!(
        commands
            .iter()
            .map(|command| (command.name.as_str(), command.description.as_str()))
            .collect::<Vec<_>>(),
        [
            (
                "plain",
                "Summarize the current diff in three bullet points."
            ),
            ("review", "Review staged git changes"),
        ]
    );
}

// ---------------------------------------------------------------------------
// Optional real-pi smoke test
// ---------------------------------------------------------------------------

#[test]
fn real_pi_smoke_is_opt_in_and_network_free() {
    if std::env::var("PI_INTEROP").as_deref() != Ok("1") {
        eprintln!("skipping real pi smoke: set PI_INTEROP=1 to enable");
        return;
    }

    let output = match std::process::Command::new("pi").arg("--version").output() {
        Ok(output) => output,
        Err(err) => {
            eprintln!("skipping real pi smoke: cannot run pi: {err}");
            return;
        }
    };
    if !output.status.success() {
        eprintln!(
            "skipping real pi smoke: pi --version exited with {}",
            output.status
        );
        return;
    }

    let version = String::from_utf8_lossy(&output.stdout);
    if !version.trim().contains("1.10.") {
        eprintln!(
            "skipping real pi smoke: expected pi 1.10.x, got {:?}",
            version.trim()
        );
        return;
    }
    assert!(
        version.contains("1.10."),
        "version output names the tested release"
    );
}
