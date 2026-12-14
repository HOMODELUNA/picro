//! `<agent-dir>/auth.json` parsing and credential resolution
//! (spec section 5.5).
//!
//! Credential priority for the selected provider:
//!
//! 1. `--api-key`
//! 2. `auth.json`
//! 3. `models.json` `apiKey`
//! 4. the provider's `*_API_KEY` environment variable
//!
//! `type: "oauth"` entries are ignored by v1: selecting a provider whose only
//! credential is OAuth is a configuration error.
//!
//! When no source yields a key, resolution is also a configuration error,
//! except for endpoints that opt out with `authHeader: false`.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde_json::Value;

use crate::config::paths;
use crate::config::secret::{self, CommandCache, Env};
use crate::error::AppError;
use crate::model::Model;

pub use crate::model::provider_env_var;

/// One provider entry in `auth.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthEntry {
    /// `type: "api_key"`; `key` still needs `$ENV`/`!command` resolution.
    ApiKey {
        key: String,
        env: BTreeMap<String, String>,
    },
    /// `type: "oauth"`; ignored by v1.
    Oauth,
    /// Any other `type`, ignored with the same semantics as OAuth.
    Unsupported(String),
}

/// Parsed `auth.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthFile {
    entries: BTreeMap<String, AuthEntry>,
}

impl AuthFile {
    /// Read `<agent-dir>/auth.json`; a missing file yields an empty file.
    pub fn load(agent_dir: &Path) -> Result<Self, AppError> {
        let path = paths::auth_path(agent_dir);
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text)
                .map_err(|err| AppError::config(format!("{}: {err}", path.display()))),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(AppError::config(format!(
                "cannot read {}: {err}",
                path.display()
            ))),
        }
    }

    /// Parse `auth.json` text.
    pub fn parse(text: &str) -> Result<Self, AppError> {
        let root: Value = serde_json::from_str(text)
            .map_err(|err| AppError::config(format!("invalid auth.json: {err}")))?;
        let object = root
            .as_object()
            .ok_or_else(|| AppError::config("auth.json must be a JSON object"))?;

        let mut entries = BTreeMap::new();
        for (provider, value) in object {
            entries.insert(provider.clone(), parse_entry(provider, value)?);
        }
        Ok(Self { entries })
    }

    /// The entry for a provider, if any.
    pub fn entry(&self, provider: &str) -> Option<&AuthEntry> {
        self.entries.get(provider)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

fn parse_entry(provider: &str, value: &Value) -> Result<AuthEntry, AppError> {
    let object = value.as_object().ok_or_else(|| {
        AppError::config(format!("auth.json entry '{provider}' must be an object"))
    })?;

    let key = object.get("key").and_then(Value::as_str);
    let entry_type = object.get("type").and_then(Value::as_str);

    match entry_type {
        Some("api_key") => {
            let key = key.ok_or_else(|| {
                AppError::config(format!(
                    "auth.json entry '{provider}' is type api_key but has no \"key\""
                ))
            })?;
            Ok(AuthEntry::ApiKey {
                key: key.to_string(),
                env: string_map(provider, "env", object.get("env"))?,
            })
        }
        // A missing type with a key is treated as an API key for compatibility.
        None if key.is_some() => Ok(AuthEntry::ApiKey {
            key: key.unwrap_or_default().to_string(),
            env: string_map(provider, "env", object.get("env"))?,
        }),
        Some("oauth") => Ok(AuthEntry::Oauth),
        Some(other) => Ok(AuthEntry::Unsupported(other.to_string())),
        None => Ok(AuthEntry::Unsupported(String::new())),
    }
}

fn string_map(
    provider: &str,
    field: &str,
    value: Option<&Value>,
) -> Result<BTreeMap<String, String>, AppError> {
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    let object = value.as_object().ok_or_else(|| {
        AppError::config(format!(
            "auth.json entry '{provider}': \"{field}\" must be an object"
        ))
    })?;
    let mut entries = BTreeMap::new();
    for (name, value) in object {
        let text = value.as_str().ok_or_else(|| {
            AppError::config(format!(
                "auth.json entry '{provider}': \"{field}.{name}\" must be a string"
            ))
        })?;
        entries.insert(name.clone(), text.to_string());
    }
    Ok(entries)
}

/// Where the selected credential came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CredentialSource {
    Cli,
    AuthFile,
    ModelsJson,
    Environment,
    #[default]
    None,
}

impl CredentialSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "--api-key",
            Self::AuthFile => "auth.json",
            Self::ModelsJson => "models.json",
            Self::Environment => "environment",
            Self::None => "none",
        }
    }
}

/// A resolved credential set for one provider/model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    /// Bearer token, when one was found.
    pub api_key: Option<String>,
    /// Resolved `models.json` headers (provider headers overlaid by model ones).
    pub headers: BTreeMap<String, String>,
    pub source: CredentialSource,
}

/// Inputs for [`resolve`].
pub struct ResolveOptions<'a> {
    /// `--api-key`, the highest-priority source.
    pub cli_api_key: Option<&'a str>,
    pub auth: &'a AuthFile,
    pub env: &'a dyn Env,
    pub commands: &'a CommandCache,
}

/// Resolve with the process environment and the shared command cache.
pub fn resolve_with_process(
    model: &Model,
    auth: &AuthFile,
    cli_api_key: Option<&str>,
) -> Result<Credentials, AppError> {
    resolve(
        model,
        &ResolveOptions {
            cli_api_key,
            auth,
            env: &secret::ProcessEnv,
            commands: CommandCache::shared(),
        },
    )
}

/// Resolve headers and API key for `model`.
pub fn resolve(model: &Model, options: &ResolveOptions<'_>) -> Result<Credentials, AppError> {
    let headers = secret::resolve_headers(&model.headers, options.env, options.commands)?;

    if let Some(key) = options
        .cli_api_key
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        return Ok(Credentials {
            api_key: Some(key.to_string()),
            headers,
            source: CredentialSource::Cli,
        });
    }

    let entry = options.auth.entry(&model.provider);

    if let Some(AuthEntry::ApiKey { key, env }) = entry {
        if let Some(value) = secret::resolve_value(key, options.env, options.commands, env)? {
            return Ok(Credentials {
                api_key: Some(value),
                headers,
                source: CredentialSource::AuthFile,
            });
        }
    }

    if let Some(raw) = model.api_key.as_deref() {
        if let Some(value) =
            secret::resolve_value(raw, options.env, options.commands, &BTreeMap::new())?
        {
            return Ok(Credentials {
                api_key: Some(value),
                headers,
                source: CredentialSource::ModelsJson,
            });
        }
    }

    let variable = provider_env_var(&model.provider);
    if let Some(value) = options
        .env
        .var(&variable)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        return Ok(Credentials {
            api_key: Some(value),
            headers,
            source: CredentialSource::Environment,
        });
    }

    if matches!(entry, Some(AuthEntry::Oauth)) {
        return Err(AppError::config(format!(
            "provider '{}' only has an OAuth credential in auth.json, which this build does not support; set an API key with --api-key or auth.json",
            model.provider
        )));
    }

    // `authHeader: false` marks a local endpoint that needs no credential.
    if model.auth_header == Some(false) {
        return Ok(Credentials {
            api_key: None,
            headers,
            source: CredentialSource::None,
        });
    }

    Err(AppError::config(format!(
        "no credentials for provider '{}': set --api-key, add an auth.json entry, set models.json apiKey, or export {variable}",
        model.provider
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::secret::MapEnv;
    use crate::model::{Api, Compat, Cost};
    use std::time::Duration;

    fn sample_model(provider: &str, api_key: Option<&str>) -> Model {
        Model {
            provider: provider.to_string(),
            id: "m".to_string(),
            name: "m".to_string(),
            api: Api::OpenAiCompletions,
            base_url: "http://localhost/v1".to_string(),
            api_key: api_key.map(str::to_string),
            headers: BTreeMap::new(),
            auth_header: None,
            reasoning: false,
            thinking_level_map: BTreeMap::new(),
            input: vec!["text".to_string()],
            cost: Cost::default(),
            context_window: 128_000,
            max_tokens: 16_384,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn auth(text: &str) -> AuthFile {
        AuthFile::parse(text).unwrap()
    }

    fn resolve_with(
        model: &Model,
        auth: &AuthFile,
        cli: Option<&str>,
        env: &MapEnv,
    ) -> Result<Credentials, AppError> {
        let commands = CommandCache::with_timeout(Duration::from_secs(5));
        resolve(
            model,
            &ResolveOptions {
                cli_api_key: cli,
                auth,
                env,
                commands: &commands,
            },
        )
    }

    #[test]
    fn cli_key_wins_over_every_other_source() {
        let model = sample_model("openai", Some("sk-models"));
        let file = auth(r#"{ "openai": { "type": "api_key", "key": "sk-auth" } }"#);
        let env = MapEnv::from_pairs([("OPENAI_API_KEY", "sk-env")]);
        let credentials = resolve_with(&model, &file, Some("sk-cli"), &env).unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-cli"));
        assert_eq!(credentials.source, CredentialSource::Cli);
    }

    #[test]
    fn sources_are_tried_in_priority_order() {
        let model = sample_model("openai", Some("sk-models"));
        let file = auth(r#"{ "openai": { "type": "api_key", "key": "sk-auth" } }"#);
        let env = MapEnv::from_pairs([("OPENAI_API_KEY", "sk-env")]);

        let credentials = resolve_with(&model, &file, None, &env).unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-auth"));
        assert_eq!(credentials.source, CredentialSource::AuthFile);

        let credentials = resolve_with(&model, &AuthFile::default(), None, &env).unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-models"));
        assert_eq!(credentials.source, CredentialSource::ModelsJson);

        let credentials = resolve_with(
            &sample_model("openai", None),
            &AuthFile::default(),
            None,
            &env,
        )
        .unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-env"));
        assert_eq!(credentials.source, CredentialSource::Environment);
    }

    #[test]
    fn provider_environment_variables_are_derived_from_the_id() {
        assert_eq!(provider_env_var("openai"), "OPENAI_API_KEY");
        assert_eq!(provider_env_var("openrouter"), "OPENROUTER_API_KEY");
        assert_eq!(provider_env_var("my-local"), "MY_LOCAL_API_KEY");
        assert_eq!(provider_env_var("a.b"), "A_B_API_KEY");

        let env = MapEnv::from_pairs([("MY_LOCAL_API_KEY", "sk-local")]);
        let credentials = resolve_with(
            &sample_model("my-local", None),
            &AuthFile::default(),
            None,
            &env,
        )
        .unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-local"));
    }

    #[test]
    fn auth_json_supports_env_and_commands() {
        let env = MapEnv::from_pairs([("STORED", "sk-stored")]);
        let file = auth(r#"{ "openai": { "type": "api_key", "key": "$STORED" } }"#);
        let credentials = resolve_with(&sample_model("openai", None), &file, None, &env).unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-stored"));

        let file = auth(r#"{ "openai": { "type": "api_key", "key": "!printf 'sk-command'" } }"#);
        let credentials = resolve_with(
            &sample_model("openai", None),
            &file,
            None,
            &MapEnv::default(),
        )
        .unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-command"));

        let file = auth(
            r#"{ "openai": { "type": "api_key", "key": "!printf '%s' \"$X\"", "env": { "X": "sk-env-arg" } } }"#,
        );
        let credentials = resolve_with(
            &sample_model("openai", None),
            &file,
            None,
            &MapEnv::default(),
        )
        .unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-env-arg"));
    }

    #[test]
    fn unresolved_auth_values_fall_through_to_later_sources() {
        let env = MapEnv::from_pairs([("OPENAI_API_KEY", "sk-env")]);
        let selected = sample_model("openai", None);

        let file = auth(r#"{ "openai": { "type": "api_key", "key": "$UNSET" } }"#);
        let credentials = resolve_with(&selected, &file, None, &env).unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-env"));

        let unset_models_key = sample_model("openai", Some("$ALSO_UNSET"));
        let credentials =
            resolve_with(&unset_models_key, &AuthFile::default(), None, &env).unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-env"));
    }

    #[test]
    fn oauth_entries_are_ignored() {
        let file = auth(r#"{ "openai": { "type": "oauth" } }"#);
        let env = MapEnv::from_pairs([("OPENAI_API_KEY", "sk-env")]);
        let credentials = resolve_with(&sample_model("openai", None), &file, None, &env).unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-env"));
        assert_eq!(credentials.source, CredentialSource::Environment);
    }

    #[test]
    fn oauth_only_credentials_are_a_config_error() {
        let file = auth(r#"{ "openai": { "type": "oauth" } }"#);
        let err = resolve_with(
            &sample_model("openai", None),
            &file,
            None,
            &MapEnv::default(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("OAuth credential"));

        // A models.json key makes the OAuth entry irrelevant.
        let credentials = resolve_with(
            &sample_model("openai", Some("sk-models")),
            &file,
            None,
            &MapEnv::default(),
        )
        .unwrap();
        assert_eq!(credentials.api_key.as_deref(), Some("sk-models"));
    }

    #[test]
    fn missing_credentials_are_a_config_error() {
        let err = resolve_with(
            &sample_model("my-local", None),
            &AuthFile::default(),
            None,
            &MapEnv::default(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let message = err.to_string();
        assert!(message.contains("my-local"), "{message}");
        assert!(message.contains("--api-key"), "{message}");
        assert!(message.contains("auth.json"), "{message}");
        assert!(message.contains("models.json apiKey"), "{message}");
        assert!(message.contains("MY_LOCAL_API_KEY"), "{message}");
    }

    #[test]
    fn auth_header_false_allows_missing_credentials() {
        let mut model = sample_model("my-local", None);
        model.auth_header = Some(false);
        let credentials =
            resolve_with(&model, &AuthFile::default(), None, &MapEnv::default()).unwrap();
        assert_eq!(credentials.api_key, None);
        assert_eq!(credentials.source, CredentialSource::None);
    }

    #[test]
    fn model_headers_are_resolved_including_env_values() {
        let mut model = sample_model("openai", None);
        model.auth_header = Some(false);
        let env = MapEnv::from_pairs([("HEADER_TOKEN", "abc")]);
        model.headers = BTreeMap::from([
            ("X-Literal".to_string(), "1".to_string()),
            ("X-Token".to_string(), "$HEADER_TOKEN".to_string()),
        ]);
        let credentials = resolve_with(&model, &AuthFile::default(), None, &env).unwrap();
        assert_eq!(
            credentials.headers,
            BTreeMap::from([
                ("X-Literal".to_string(), "1".to_string()),
                ("X-Token".to_string(), "abc".to_string()),
            ])
        );
    }

    #[test]
    fn auth_json_parses_known_entry_shapes() {
        let file = auth(
            r#"{
                "openai": { "type": "api_key", "key": "sk-a" },
                "legacy": { "key": "sk-b" },
                "anthropic": { "type": "oauth" },
                "other": { "type": "weird" }
            }"#,
        );
        assert_eq!(file.len(), 4);
        assert!(matches!(
            file.entry("openai"),
            Some(AuthEntry::ApiKey { key, .. }) if key == "sk-a"
        ));
        assert!(matches!(
            file.entry("legacy"),
            Some(AuthEntry::ApiKey { key, .. }) if key == "sk-b"
        ));
        assert_eq!(file.entry("anthropic"), Some(&AuthEntry::Oauth));
        assert_eq!(
            file.entry("other"),
            Some(&AuthEntry::Unsupported("weird".to_string()))
        );
    }

    #[test]
    fn invalid_auth_json_is_a_config_error() {
        for text in ["[]", "{ nope", r#"{ "openai": { "type": "api_key" } }"#] {
            let err = AuthFile::parse(text).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{text}");
        }
    }

    #[test]
    fn missing_auth_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = AuthFile::load(dir.path()).unwrap();
        assert!(file.is_empty());
    }

    #[test]
    fn auth_file_errors_include_the_path() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("auth.json"), "{ nope").unwrap();
        let err = AuthFile::load(dir.path()).unwrap_err();
        assert!(err.to_string().contains("auth.json"));
    }
}
