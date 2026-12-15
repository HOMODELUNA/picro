//! `<agent-dir>/models.json` parsing (spec sections 5.4 and 6.2).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::config::Diagnostics;
use crate::config::paths;
use crate::error::AppError;
use crate::model::registry::Registry;
use crate::model::{
    ANTHROPIC_MESSAGES, Api, Compat, Cost, OPENAI_BASE_URL, OPENAI_COMPLETIONS, Provider,
};

/// Where users can find a complete example.
const MODELS_EXAMPLE_HINT: &str =
    "see docs/spec/02-config.md (Appendix D) for a models.json example";

const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;
const DEFAULT_MAX_TOKENS: u64 = 16_384;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawProvider {
    name: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    api: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    auth_header: Option<bool>,
    models: Option<Vec<Value>>,
    model_overrides: Option<BTreeMap<String, Value>>,
    compat: Option<RawCompat>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawModel {
    id: Option<String>,
    name: Option<String>,
    api: Option<String>,
    base_url: Option<String>,
    reasoning: Option<bool>,
    thinking_level_map: Option<BTreeMap<String, Option<String>>>,
    input: Option<Vec<String>>,
    cost: Option<RawCost>,
    context_window: Option<u64>,
    max_tokens: Option<u64>,
    headers: Option<BTreeMap<String, String>>,
    compat: Option<RawCompat>,
    sampling_params: Option<Value>,
    sampling_params_by_thinking_level: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawCost {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawCompat {
    supports_developer_role: Option<bool>,
    requires_non_null_assistant_content: Option<bool>,
    requires_assistant_after_tool_result: Option<bool>,
    requires_tool_result_name: Option<bool>,
    supports_usage_in_streaming: Option<bool>,
    supports_finish_reason: Option<bool>,
    max_tokens_field: Option<String>,
    thinking_format: Option<String>,
}

impl From<RawCompat> for Compat {
    fn from(raw: RawCompat) -> Self {
        Self {
            supports_developer_role: raw.supports_developer_role,
            requires_non_null_assistant_content: raw.requires_non_null_assistant_content,
            requires_assistant_after_tool_result: raw.requires_assistant_after_tool_result,
            requires_tool_result_name: raw.requires_tool_result_name,
            supports_usage_in_streaming: raw.supports_usage_in_streaming,
            supports_finish_reason: raw.supports_finish_reason,
            max_tokens_field: raw.max_tokens_field,
            thinking_format: raw.thinking_format,
        }
    }
}

impl From<RawCost> for Cost {
    fn from(raw: RawCost) -> Self {
        Self {
            input: raw.input.unwrap_or(0.0),
            output: raw.output.unwrap_or(0.0),
            cache_read: raw.cache_read.unwrap_or(0.0),
            cache_write: raw.cache_write.unwrap_or(0.0),
        }
    }
}

/// Load `<agent-dir>/models.json` and build the registry.
pub fn load_registry(
    agent_dir: &Path,
    diagnostics: &mut Diagnostics,
) -> Result<Registry, AppError> {
    let path = paths::models_path(agent_dir);
    match fs::read_to_string(&path) {
        Ok(text) => build(&text, &path.display().to_string(), diagnostics),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(AppError::config(format!(
            "no models available: {} does not exist; {MODELS_EXAMPLE_HINT}",
            path.display()
        ))),
        Err(err) => Err(AppError::config(format!(
            "cannot read {}: {err}",
            path.display()
        ))),
    }
}

/// Parse `models.json` text without touching the filesystem.
pub fn parse_registry(text: &str, diagnostics: &mut Diagnostics) -> Result<Registry, AppError> {
    build(text, "models.json", diagnostics)
}

fn build(text: &str, origin: &str, diagnostics: &mut Diagnostics) -> Result<Registry, AppError> {
    let root: Value = serde_json::from_str(text)
        .map_err(|err| AppError::config(format!("{origin}: invalid JSON: {err}")))?;
    let object = root
        .as_object()
        .ok_or_else(|| AppError::config(format!("{origin}: must be a JSON object")))?;
    let providers_value = object
        .get("providers")
        .ok_or_else(|| AppError::config(format!("{origin}: missing \"providers\" object")))?;
    let providers_map = providers_value
        .as_object()
        .ok_or_else(|| AppError::config(format!("{origin}: \"providers\" must be an object")))?;
    if providers_map.is_empty() {
        return Err(AppError::config(format!(
            "{origin}: \"providers\" must not be empty; {MODELS_EXAMPLE_HINT}"
        )));
    }

    let mut providers = BTreeMap::new();
    let mut models = Vec::new();

    // Iterate providers in ID order regardless of how the JSON object was
    // ordered, matching the registry's documented model order.
    let providers_sorted = providers_map.iter().collect::<BTreeMap<&String, &Value>>();
    for (provider_id, provider_value) in providers_sorted {
        let raw: RawProvider = serde_json::from_value(provider_value.clone())
            .map_err(|err| config_at(origin, provider_id, err))?;

        let declared_api = match raw.api.as_deref() {
            None => None,
            Some(value) => Some(parse_api(value).map_err(|err| {
                AppError::config(format!("{origin}: provider '{provider_id}': {err}"))
            })?),
        };

        // `anthropic` entries are ignored in v1 even when `api` is omitted.
        if declared_api == Some(Api::AnthropicMessages)
            || (declared_api.is_none() && provider_id == ANTHROPIC_PROVIDER_ID)
        {
            diagnostics.warn_once(format!(
                "skipping provider '{provider_id}': {ANTHROPIC_MESSAGES} is not supported in this build"
            ));
            continue;
        }

        let base_url = match raw.base_url {
            Some(base_url) => base_url,
            None if provider_id == OPENAI_PROVIDER_ID => OPENAI_BASE_URL.to_string(),
            None => {
                return Err(AppError::config(format!(
                    "{origin}: provider '{provider_id}' must set \"baseUrl\""
                )));
            }
        };

        let api = match declared_api {
            Some(api) => api,
            None if provider_id == OPENAI_PROVIDER_ID => Api::OpenAiCompletions,
            None => {
                return Err(AppError::config(format!(
                    "{origin}: provider '{provider_id}' must set \"api\": \"{OPENAI_COMPLETIONS}\""
                )));
            }
        };

        let provider = Provider {
            id: provider_id.clone(),
            name: raw.name,
            base_url,
            api,
            api_key: raw.api_key,
            headers: raw.headers.unwrap_or_default(),
            auth_header: raw.auth_header,
            compat: raw.compat.map(Compat::from).unwrap_or_default(),
        };

        let declared_models = raw.models.unwrap_or_default();
        if declared_models.is_empty() {
            return Err(AppError::config(format!(
                "{origin}: provider '{provider_id}' must declare at least one model in \"models[]\"; {MODELS_EXAMPLE_HINT}"
            )));
        }

        let mut entries: Vec<(Value, crate::model::Model)> = Vec::new();

        for (index, model_value) in declared_models.into_iter().enumerate() {
            let context = format!("{origin}: provider '{provider_id}': model #{}", index + 1);
            let Some(model) = build_model(&provider, &model_value, &context, diagnostics)? else {
                continue;
            };

            if let Some(position) = entries.iter().position(|(_, entry)| entry.id == model.id) {
                diagnostics.warn_once(format!(
                    "duplicate model '{}' in provider '{provider_id}': the later definition wins",
                    model.id
                ));
                entries.remove(position);
            }
            entries.push((model_value, model));
        }

        for (override_id, override_value) in raw.model_overrides.unwrap_or_default() {
            let Some(position) = entries
                .iter()
                .position(|(_, entry)| entry.id == override_id)
            else {
                diagnostics.warn_once(format!(
                    "modelOverrides for unknown model '{override_id}' in provider '{provider_id}' is ignored"
                ));
                continue;
            };

            let merged = merge_json(entries[position].0.clone(), override_value);
            let context =
                format!("{origin}: provider '{provider_id}': modelOverrides['{override_id}']");
            match build_model(&provider, &merged, &context, diagnostics)? {
                Some(model) => {
                    entries[position] = (merged, model);
                }
                None => {
                    entries.remove(position);
                }
            }
        }

        // A provider whose models were all skipped has nothing to contribute.
        if entries.is_empty() {
            continue;
        }

        providers.insert(provider_id.clone(), provider);
        models.extend(entries.into_iter().map(|(_, model)| model));
    }

    if models.is_empty() {
        return Err(AppError::config(format!(
            "{origin}: no models available; {MODELS_EXAMPLE_HINT}"
        )));
    }

    Ok(Registry::new(providers, models))
}

const OPENAI_PROVIDER_ID: &str = "openai";
const ANTHROPIC_PROVIDER_ID: &str = "anthropic";

fn config_at(origin: &str, provider_id: &str, err: serde_json::Error) -> AppError {
    AppError::config(format!("{origin}: provider '{provider_id}': {err}"))
}

fn parse_api(value: &str) -> Result<Api, String> {
    match value {
        OPENAI_COMPLETIONS => Ok(Api::OpenAiCompletions),
        ANTHROPIC_MESSAGES => Ok(Api::AnthropicMessages),
        other => Err(format!(
            "unsupported api '{other}'; v1 supports only '{OPENAI_COMPLETIONS}'"
        )),
    }
}

fn build_model(
    provider: &Provider,
    value: &Value,
    context: &str,
    diagnostics: &mut Diagnostics,
) -> Result<Option<crate::model::Model>, AppError> {
    let raw: RawModel = serde_json::from_value(value.clone())
        .map_err(|err| AppError::config(format!("{context}: {err}")))?;

    let id = raw.id.unwrap_or_default();
    if id.trim().is_empty() {
        return Err(AppError::config(format!(
            "{context}: model must have a non-empty \"id\""
        )));
    }

    let api = match raw.api.as_deref() {
        None => provider.api,
        Some(value) => {
            parse_api(value).map_err(|err| AppError::config(format!("{context}: {err}")))?
        }
    };

    if api == Api::AnthropicMessages {
        diagnostics.warn_once(format!(
            "skipping model '{}' from provider '{}': {ANTHROPIC_MESSAGES} is not supported in this build",
            id, provider.id
        ));
        return Ok(None);
    }

    let mut headers = provider.headers.clone();
    headers.extend(raw.headers.unwrap_or_default());

    let compat = provider
        .compat
        .merged_with(&raw.compat.map(Compat::from).unwrap_or_default());

    Ok(Some(crate::model::Model {
        provider: provider.id.clone(),
        name: raw.name.unwrap_or_else(|| id.clone()),
        id,
        api,
        base_url: raw.base_url.unwrap_or_else(|| provider.base_url.clone()),
        api_key: provider.api_key.clone(),
        headers,
        auth_header: provider.auth_header,
        reasoning: raw.reasoning.unwrap_or(false),
        thinking_level_map: raw.thinking_level_map.unwrap_or_default(),
        input: raw.input.unwrap_or_else(|| vec!["text".to_string()]),
        cost: raw.cost.map(Cost::from).unwrap_or_default(),
        context_window: raw.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW),
        max_tokens: raw.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        compat,
        sampling_params: raw.sampling_params,
        sampling_params_by_thinking_level: raw.sampling_params_by_thinking_level,
    }))
}

/// Object fields merge recursively; every other value is replaced.
fn merge_json(base: Value, overlay: Value) -> Value {
    match (base, overlay) {
        (Value::Object(mut base_map), Value::Object(overlay_map)) => {
            for (key, overlay_value) in overlay_map {
                let merged = match base_map.remove(&key) {
                    Some(base_value) => merge_json(base_value, overlay_value),
                    None => overlay_value,
                };
                base_map.insert(key, merged);
            }
            Value::Object(base_map)
        }
        (_, overlay) => overlay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Diagnostics;

    fn parse(text: &str) -> Result<Registry, AppError> {
        let mut diagnostics = Diagnostics::new();
        parse_registry(text, &mut diagnostics)
    }

    fn parse_with_warnings(text: &str) -> (Registry, Vec<String>) {
        let mut diagnostics = Diagnostics::new();
        let registry = parse_registry(text, &mut diagnostics).unwrap();
        (registry, diagnostics.messages().to_vec())
    }

    fn error_text(text: &str) -> String {
        parse(text).unwrap_err().to_string()
    }

    #[test]
    fn openai_provider_defaults_base_url_and_api() {
        let registry =
            parse(r#"{ "providers": { "openai": { "models": [{ "id": "m" }] } } }"#).unwrap();
        let model = &registry.models()[0];
        assert_eq!(model.provider, "openai");
        assert_eq!(model.id, "m");
        assert_eq!(model.name, "m");
        assert_eq!(model.base_url, OPENAI_BASE_URL);
        assert_eq!(model.api, Api::OpenAiCompletions);
        assert_eq!(model.context_window, 128_000);
        assert_eq!(model.max_tokens, 16_384);
        assert_eq!(model.input, ["text"]);
        assert_eq!(model.cost, Cost::default());
        assert_eq!(model.auth_header, None);
    }

    #[test]
    fn custom_providers_require_base_url_and_api() {
        let missing_base = error_text(
            r#"{ "providers": { "local": { "api": "openai-completions", "models": [{ "id": "m" }] } } }"#,
        );
        assert!(
            missing_base.contains("must set \"baseUrl\""),
            "{missing_base}"
        );

        let missing_api = error_text(
            r#"{ "providers": { "local": { "baseUrl": "http://localhost/v1", "models": [{ "id": "m" }] } } }"#,
        );
        assert!(missing_api.contains("must set \"api\""), "{missing_api}");
    }

    #[test]
    fn model_level_settings_override_provider_defaults() {
        let registry = parse(
            r#"{ "providers": { "local": {
                "name": "Local",
                "baseUrl": "http://localhost/v1",
                "api": "openai-completions",
                "apiKey": "sk-local",
                "headers": { "X-Provider": "1" },
                "authHeader": true,
                "models": [{
                    "id": "m",
                    "name": "Model M",
                    "baseUrl": "http://localhost:8080/v1",
                    "api": "openai-completions",
                    "reasoning": true,
                    "thinkingLevelMap": { "high": "high", "max": null },
                    "input": ["text"],
                    "cost": { "input": 1.5, "output": 2.0, "tiers": [] },
                    "contextWindow": 200000,
                    "maxTokens": 64000,
                    "headers": { "X-Model": "1" },
                    "compat": { "thinkingFormat": "openrouter" }
                }]
            } } }"#,
        )
        .unwrap();

        let provider = registry.provider("local").unwrap();
        assert_eq!(provider.name.as_deref(), Some("Local"));
        assert_eq!(provider.api_key.as_deref(), Some("sk-local"));
        assert_eq!(provider.auth_header, Some(true));

        let model = &registry.models()[0];
        assert_eq!(model.name, "Model M");
        assert_eq!(model.base_url, "http://localhost:8080/v1");
        assert!(model.reasoning);
        assert_eq!(model.context_window, 200_000);
        assert_eq!(model.max_tokens, 64_000);
        assert_eq!(model.api_key.as_deref(), Some("sk-local"));
        assert_eq!(model.auth_header, Some(true));
        assert_eq!(model.cost.input, 1.5);
        assert_eq!(
            model.thinking_level_map.get("max"),
            Some(&None),
            "null levels stay unavailable"
        );
        assert_eq!(model.compat.thinking_format.as_deref(), Some("openrouter"));
        assert_eq!(
            model.headers.get("X-Provider").map(String::as_str),
            Some("1")
        );
        assert_eq!(model.headers.get("X-Model").map(String::as_str), Some("1"));
    }

    #[test]
    fn anthropic_providers_are_skipped_with_one_warning() {
        let text = r#"{ "providers": {
            "anthropic": {
                "baseUrl": "https://api.anthropic.com",
                "api": "anthropic-messages",
                "models": [{ "id": "claude" }]
            },
            "openai": { "models": [{ "id": "gpt-5.1" }] }
        } }"#;

        let (registry, warnings) = parse_with_warnings(text);
        assert_eq!(registry.available_ids(), ["openai/gpt-5.1"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("skipping provider 'anthropic'"));
        assert!(warnings[0].contains("anthropic-messages"));
    }

    #[test]
    fn anthropic_provider_name_is_skipped_even_without_api() {
        let (registry, warnings) = parse_with_warnings(
            r#"{ "providers": {
                "anthropic": { "models": [{ "id": "claude" }] },
                "openai": { "models": [{ "id": "gpt-5.1" }] }
            } }"#,
        );
        assert_eq!(registry.available_ids(), ["openai/gpt-5.1"]);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn anthropic_models_are_skipped_with_a_warning() {
        let (registry, warnings) = parse_with_warnings(
            r#"{ "providers": {
                "mixed": {
                    "baseUrl": "http://localhost/v1",
                    "api": "openai-completions",
                    "models": [
                        { "id": "keep" },
                        { "id": "skip", "api": "anthropic-messages" }
                    ]
                }
            } }"#,
        );
        assert_eq!(registry.available_ids(), ["mixed/keep"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("skipping model 'skip'"));
    }

    #[test]
    fn other_apis_are_config_errors() {
        let err = parse(
            r#"{ "providers": {
            "openai": { "models": [{ "id": "m", "api": "openai-responses" }] }
        } }"#,
        );
        let err = err.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.to_string()
                .contains("unsupported api 'openai-responses'")
        );
    }

    #[test]
    fn duplicate_model_ids_keep_the_later_definition() {
        let (registry, warnings) = parse_with_warnings(
            r#"{ "providers": { "openai": { "models": [
                { "id": "m", "name": "First" },
                { "id": "m", "name": "Second" }
            ] } } }"#,
        );
        assert_eq!(registry.models().len(), 1);
        assert_eq!(registry.models()[0].name, "Second");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("duplicate model 'm'"));
    }

    #[test]
    fn model_overrides_merge_objects_and_replace_scalars() {
        let (registry, warnings) = parse_with_warnings(
            r#"{ "providers": { "openai": {
                "models": [{ "id": "m", "name": "Old", "cost": { "input": 1.0, "output": 2.0 } }],
                "modelOverrides": {
                    "m": { "name": "New", "cost": { "output": 3.5 }, "reasoning": true }
                }
            } } }"#,
        );

        let model = &registry.models()[0];
        assert_eq!(model.name, "New");
        assert!(model.reasoning);
        assert_eq!(model.cost.input, 1.0);
        assert_eq!(model.cost.output, 3.5);
        assert!(warnings.is_empty());
    }

    #[test]
    fn unknown_override_ids_warn_and_are_ignored() {
        let (registry, warnings) = parse_with_warnings(
            r#"{ "providers": { "openai": {
                "models": [{ "id": "m" }],
                "modelOverrides": { "ghost": { "name": "Ghost" } }
            } } }"#,
        );
        assert_eq!(registry.models().len(), 1);
        assert_eq!(registry.models()[0].name, "m");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("unknown model 'ghost'"));
    }

    #[test]
    fn no_usable_models_points_at_the_documented_example() {
        for text in [
            r#"{ "providers": { "anthropic": { "api": "anthropic-messages", "models": [{ "id": "c" }] } } }"#,
            r#"{ "providers": { "mixed": {
                "baseUrl": "http://localhost/v1",
                "api": "openai-completions",
                "models": [{ "id": "c", "api": "anthropic-messages" }]
            } } }"#,
        ] {
            let err = parse(text).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{text}");
            let message = err.to_string();
            assert!(message.contains("no models available"), "{message}");
            assert!(message.contains("docs/spec/02-config.md"), "{message}");
        }
    }

    #[test]
    fn providers_must_declare_at_least_one_model() {
        for text in [
            r#"{ "providers": { "openai": { "modelOverrides": { "m": { "name": "x" } } } } }"#,
            r#"{ "providers": { "openai": { "models": [] } } }"#,
        ] {
            let err = parse(text).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{text}");
            let message = err.to_string();
            assert!(message.contains("provider 'openai'"), "{message}");
            assert!(message.contains("models[]"), "{message}");
            assert!(message.contains("docs/spec/02-config.md"), "{message}");
        }
    }

    #[test]
    fn providers_whose_models_are_all_skipped_are_not_registered() {
        let (registry, warnings) = parse_with_warnings(
            r#"{ "providers": {
                "mixed": {
                    "baseUrl": "http://localhost/v1",
                    "api": "openai-completions",
                    "models": [{ "id": "skip", "api": "anthropic-messages" }]
                },
                "openai": { "models": [{ "id": "gpt-5.1" }] }
            } }"#,
        );
        assert!(registry.provider("mixed").is_none());
        assert_eq!(registry.available_ids(), ["openai/gpt-5.1"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("skipping model 'skip'"));
    }

    #[test]
    fn missing_models_file_is_a_config_error_with_the_example_pointer() {
        let dir = tempfile::tempdir().unwrap();
        let mut diagnostics = Diagnostics::new();
        let err = load_registry(dir.path(), &mut diagnostics).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("models.json"));
        assert!(err.to_string().contains("docs/spec/02-config.md"));
    }

    #[test]
    fn structural_errors_are_config_errors() {
        for text in [
            "{ not json",
            "[]",
            r#"{ "providers": {} }"#,
            r#"{ "other": {} }"#,
            r#"{ "providers": [] }"#,
        ] {
            let err = parse(text).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{text}");
        }
    }

    #[test]
    fn models_require_a_non_empty_id() {
        for model in ["{}", r#"{ "id": "  " }"#] {
            let text = format!(r#"{{ "providers": {{ "openai": {{ "models": [{model}] }} }} }}"#);
            let err = parse(&text).unwrap_err();
            assert_eq!(err.exit_code(), 2);
            assert!(err.to_string().contains("non-empty \"id\""));
        }
    }

    #[test]
    fn schema_and_unknown_model_keys_are_ignored() {
        let registry = parse(
            r#"{
                "$schema": "https://pi.dev/schemas/models.schema.json",
                "providers": { "openai": { "models": [{
                    "id": "m",
                    "inputLimits": {},
                    "promptCache": true,
                    "unknownField": 1
                }] } }
            }"#,
        )
        .unwrap();
        assert_eq!(registry.available_ids(), ["openai/m"]);
    }
}
