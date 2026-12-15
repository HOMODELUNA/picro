//! Model selection: `--model`, `--provider`, `--models`, and settings defaults
//! (spec sections 6.1 and 6.2).

use std::fmt;

use crate::config::settings::Settings;
use crate::error::AppError;
use crate::model::registry::Registry;
use crate::model::{Model, ThinkingLevel, thinking};

/// Model-related CLI inputs.
#[derive(Debug, Clone, Copy, Default)]
pub struct Selection<'a> {
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub models: Option<&'a str>,
    /// `--thinking`; overrides the `:<level>` suffix and settings.
    pub thinking: Option<ThinkingLevel>,
}

/// A selected model plus its effective thinking level.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedModel {
    pub model: Model,
    pub thinking: ThinkingLevel,
}

#[derive(Debug, Clone, Copy)]
enum PatternSource {
    CliModel,
    DefaultModel,
}

impl fmt::Display for PatternSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CliModel => f.write_str("--model"),
            Self::DefaultModel => f.write_str("settings.defaultModel"),
        }
    }
}

/// Split a comma-separated pattern list, trimming whitespace and empties.
pub fn split_patterns(spec: &str) -> Vec<String> {
    spec.split(',')
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether a `--models`/`enabledModels` pattern matches a model.
///
/// Patterns containing `/` match `provider/id`; other patterns match the bare
/// model ID. `*` and `?` wildcards are supported and matching is
/// case-insensitive.
pub fn matches_pattern(pattern: &str, model: &Model) -> bool {
    if pattern.contains('/') {
        glob_match(pattern, &model.qualified_id())
    } else {
        glob_match(pattern, &model.id)
    }
}

/// Split an optional `:<thinking>` suffix off a model pattern.
pub fn parse_model_pattern(pattern: &str) -> (String, Option<ThinkingLevel>) {
    if let Some((base, suffix)) = pattern.rsplit_once(':') {
        if let Some(level) = ThinkingLevel::parse(suffix) {
            return (base.to_string(), Some(level));
        }
    }
    (pattern.to_string(), None)
}

/// Apply `--models`, falling back to `enabledModels`, to the registry.
pub fn filter_candidates<'a>(
    registry: &'a Registry,
    settings: &Settings,
    models: Option<&str>,
) -> Result<Vec<&'a Model>, AppError> {
    let all = registry.models().iter().collect::<Vec<_>>();

    let (patterns, origin) = match models {
        Some(spec) => {
            let patterns = split_patterns(spec);
            if patterns.is_empty() {
                return Err(AppError::config(
                    "--models requires at least one model pattern",
                ));
            }
            (patterns, "--models")
        }
        None if !settings.enabled_models.is_empty() => {
            (settings.enabled_models.clone(), "enabledModels")
        }
        None => return Ok(all),
    };

    let filtered = all
        .iter()
        .copied()
        .filter(|model| {
            patterns
                .iter()
                .any(|pattern| matches_pattern(pattern, model))
        })
        .collect::<Vec<_>>();

    if filtered.is_empty() {
        return Err(AppError::config(format!(
            "no models match {origin} '{}'; available models: {}",
            patterns.join(","),
            join_ids(&all)
        )));
    }

    Ok(filtered)
}

/// Resolve the model for this run.
pub fn select(
    registry: &Registry,
    settings: &Settings,
    selection: &Selection<'_>,
) -> Result<SelectedModel, AppError> {
    if registry.is_empty() {
        return Err(AppError::config("no models available"));
    }

    let candidates = filter_candidates(registry, settings, selection.models)?;

    if let Some(pattern) = selection.model {
        let (pattern, suffix) = parse_model_pattern(pattern);
        let model = match_model(
            &candidates,
            &pattern,
            selection.provider,
            PatternSource::CliModel,
        )?;
        return Ok(SelectedModel {
            model: model.clone(),
            thinking: thinking::resolve(model, selection.thinking.or(suffix), settings),
        });
    }

    if let Some(default_model) = settings.default_model.as_deref() {
        let (pattern, suffix) = parse_model_pattern(default_model);
        let model = match_model(
            &candidates,
            &pattern,
            settings.default_provider.as_deref(),
            PatternSource::DefaultModel,
        )?;
        return Ok(SelectedModel {
            model: model.clone(),
            thinking: thinking::resolve(model, selection.thinking.or(suffix), settings),
        });
    }

    if candidates.len() == 1 {
        let model = candidates[0];
        return Ok(SelectedModel {
            model: model.clone(),
            thinking: thinking::resolve(model, selection.thinking, settings),
        });
    }

    Err(AppError::config(format!(
        "multiple models available: {}; use --model to choose one",
        join_ids(&candidates)
    )))
}

fn match_model<'a>(
    candidates: &[&'a Model],
    pattern: &str,
    provider_hint: Option<&str>,
    source: PatternSource,
) -> Result<&'a Model, AppError> {
    let subset = match provider_hint {
        Some(hint) => candidates
            .iter()
            .copied()
            .filter(|model| model.provider == hint)
            .collect::<Vec<_>>(),
        None => candidates.to_vec(),
    };

    if subset.is_empty() {
        return Err(AppError::config(format!(
            "no models available for provider '{}'; available providers: {}",
            provider_hint.unwrap_or_default(),
            providers_of(candidates).join(", ")
        )));
    }

    if let Some((provider, id)) = pattern.split_once('/') {
        if let Some(model) = subset
            .iter()
            .copied()
            .find(|model| model.provider == provider && model.id == id)
        {
            return Ok(model);
        }
    }

    let exact = subset
        .iter()
        .copied()
        .filter(|model| model.id == pattern)
        .collect::<Vec<_>>();

    match exact.len() {
        1 => return Ok(exact[0]),
        count if count > 1 => {
            let with_credentials = exact
                .iter()
                .copied()
                .filter(|model| model.declares_credentials())
                .collect::<Vec<_>>();
            if with_credentials.len() == 1 {
                return Ok(with_credentials[0]);
            }
            return Err(AppError::config(format!(
                "multiple providers define model '{pattern}': {}; use --provider to choose one",
                join_ids(&exact)
            )));
        }
        _ => {}
    }

    let needle = pattern.to_lowercase();
    let fuzzy = subset
        .iter()
        .copied()
        .filter(|model| {
            model.id.to_lowercase().contains(&needle)
                || model.name.to_lowercase().contains(&needle)
                || model.qualified_id().to_lowercase().contains(&needle)
        })
        .collect::<Vec<_>>();

    match fuzzy.len() {
        1 => Ok(fuzzy[0]),
        0 => Err(AppError::config(format!(
            "no model matches {source} '{pattern}'; available models: {}",
            join_ids(candidates)
        ))),
        _ => Err(AppError::config(format!(
            "multiple models match {source} '{pattern}': {}; use a more specific pattern",
            join_ids(&fuzzy)
        ))),
    }
}

fn join_ids(models: &[&Model]) -> String {
    if models.is_empty() {
        return "(none)".to_string();
    }
    models
        .iter()
        .map(|model| model.qualified_id())
        .collect::<Vec<_>>()
        .join(", ")
}

fn providers_of(models: &[&Model]) -> Vec<String> {
    let mut providers = Vec::new();
    for model in models {
        if !providers.contains(&model.provider) {
            providers.push(model.provider.clone());
        }
    }
    providers
}

/// Case-insensitive glob match supporting `*` and `?`.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.to_lowercase().chars().collect::<Vec<_>>();
    let text = text.to_lowercase().chars().collect::<Vec<_>>();

    let (mut pattern_index, mut text_index) = (0, 0);
    let mut star = None;

    while text_index < text.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == '?' || pattern[pattern_index] == text[text_index])
        {
            pattern_index += 1;
            text_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == '*' {
            star = Some((pattern_index, text_index));
            pattern_index += 1;
        } else if let Some((star_pattern, star_text)) = star {
            pattern_index = star_pattern + 1;
            text_index = star_text + 1;
            star = Some((star_pattern, star_text + 1));
        } else {
            return false;
        }
    }

    while pattern_index < pattern.len() && pattern[pattern_index] == '*' {
        pattern_index += 1;
    }

    pattern_index == pattern.len()
}

/// Why a model pattern did not resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelMatchError {
    NoMatch,
    Ambiguous(Vec<String>),
}

impl fmt::Display for ModelMatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoMatch => f.write_str("no matching model"),
            Self::Ambiguous(models) => write!(
                f,
                "multiple models match: {}; use provider/model",
                models.join(", ")
            ),
        }
    }
}

/// Resolve a `/model` pattern against the filtered model list.
///
/// Exact `provider/id` wins, then an exact bare ID, then a unique
/// case-insensitive substring match on the ID, name, or qualified ID.
pub fn find_model<'a>(models: &'a [Model], pattern: &str) -> Result<&'a Model, ModelMatchError> {
    if let Some((provider, id)) = pattern.split_once('/') {
        if let Some(model) = models
            .iter()
            .find(|model| model.provider == provider && model.id == id)
        {
            return Ok(model);
        }
    }

    let exact = models
        .iter()
        .filter(|model| model.id == pattern)
        .collect::<Vec<_>>();
    match exact.len() {
        1 => return Ok(exact[0]),
        count if count > 1 => return Err(ModelMatchError::Ambiguous(qualified(&exact))),
        _ => {}
    }

    let needle = pattern.to_lowercase();
    let fuzzy = models
        .iter()
        .filter(|model| {
            model.id.to_lowercase().contains(&needle)
                || model.name.to_lowercase().contains(&needle)
                || model.qualified_id().to_lowercase().contains(&needle)
        })
        .collect::<Vec<_>>();

    match fuzzy.len() {
        1 => Ok(fuzzy[0]),
        0 => Err(ModelMatchError::NoMatch),
        _ => Err(ModelMatchError::Ambiguous(qualified(&fuzzy))),
    }
}

fn qualified(models: &[&Model]) -> Vec<String> {
    models.iter().map(|model| model.qualified_id()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(provider: &str, id: &str) -> Model {
        Model {
            provider: provider.to_string(),
            id: id.to_string(),
            name: id.to_string(),
            api: crate::model::Api::OpenAiCompletions,
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key: None,
            headers: Default::default(),
            auth_header: None,
            reasoning: true,
            thinking_level_map: Default::default(),
            input: vec!["text".to_string()],
            cost: crate::model::Cost::default(),
            context_window: 1000,
            max_tokens: 100,
            compat: crate::model::Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn matching_models() -> Vec<Model> {
        vec![
            model("openai", "gpt-5.1"),
            model("openai", "gpt-5.1-mini"),
            model("local", "llama3"),
            model("alpha", "shared"),
            model("beta", "shared"),
        ]
    }

    #[test]
    fn model_matching_prefers_exact_then_unique_fuzzy_matches() {
        let models = matching_models();
        assert_eq!(
            find_model(&models, "openai/gpt-5.1-mini")
                .unwrap()
                .qualified_id(),
            "openai/gpt-5.1-mini"
        );
        assert_eq!(
            find_model(&models, "llama3").unwrap().qualified_id(),
            "local/llama3"
        );
        assert_eq!(
            find_model(&models, "MINI").unwrap().qualified_id(),
            "openai/gpt-5.1-mini"
        );
        assert_eq!(
            find_model(&models, "missing"),
            Err(ModelMatchError::NoMatch)
        );
    }

    #[test]
    fn ambiguous_model_patterns_are_errors() {
        let models = matching_models();
        match find_model(&models, "shared") {
            Err(ModelMatchError::Ambiguous(found)) => {
                assert_eq!(found, ["alpha/shared", "beta/shared"]);
            }
            other => panic!("expected ambiguity, got {other:?}"),
        }
        match find_model(&models, "gpt") {
            Err(ModelMatchError::Ambiguous(found)) => assert_eq!(found.len(), 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }
    }
    use crate::config::parse_registry;
    use crate::config::settings;
    use serde_json::{Value, json};

    fn registry(text: &str) -> Registry {
        let mut diagnostics = crate::config::Diagnostics::new();
        parse_registry(text, &mut diagnostics).unwrap()
    }

    fn settings_from(value: Value) -> Settings {
        let mut diagnostics = crate::config::Diagnostics::new();
        settings::parse(&value, &mut diagnostics).unwrap()
    }

    fn two_provider_registry() -> Registry {
        registry(
            r#"{
                "providers": {
                    "openai": {
                        "apiKey": "sk-test",
                        "models": [
                            {
                                "id": "gpt-5.1",
                                "name": "GPT-5.1",
                                "reasoning": true,
                                "thinkingLevelMap": { "xhigh": "xhigh" }
                            },
                            { "id": "gpt-5.1-mini", "name": "GPT-5.1 Mini" }
                        ]
                    },
                    "local": {
                        "baseUrl": "http://localhost:11434/v1",
                        "api": "openai-completions",
                        "models": [{ "id": "llama3", "name": "Llama 3" }]
                    }
                }
            }"#,
        )
    }

    fn select_with(
        registry: &Registry,
        settings: &Settings,
        pattern: &str,
    ) -> Result<String, String> {
        select(
            registry,
            settings,
            &Selection {
                provider: None,
                model: Some(pattern),
                models: None,
                thinking: None,
            },
        )
        .map(|selected| selected.model.qualified_id())
        .map_err(|err| err.to_string())
    }

    #[test]
    fn resolves_an_exact_model_id() {
        let registry = two_provider_registry();
        assert_eq!(
            select_with(&registry, &Settings::default(), "llama3").unwrap(),
            "local/llama3"
        );
    }

    #[test]
    fn resolves_provider_slash_id_exactly() {
        let registry = two_provider_registry();
        assert_eq!(
            select_with(&registry, &Settings::default(), "openai/gpt-5.1").unwrap(),
            "openai/gpt-5.1"
        );
    }

    #[test]
    fn strips_a_thinking_suffix_and_reports_it() {
        let registry = two_provider_registry();
        let selected = select(
            &registry,
            &Settings::default(),
            &Selection {
                provider: None,
                model: Some("openai/gpt-5.1:xhigh"),
                models: None,
                thinking: None,
            },
        )
        .unwrap();
        assert_eq!(selected.model.qualified_id(), "openai/gpt-5.1");
        assert_eq!(selected.thinking, ThinkingLevel::Xhigh);

        assert_eq!(
            parse_model_pattern("gpt-5.1:not-a-level").0,
            "gpt-5.1:not-a-level"
        );
    }

    #[test]
    fn thinking_priority_starts_with_the_cli_flag() {
        let registry = two_provider_registry();
        let settings = settings_from(json!({
            "defaultThinkingLevel": "low",
            "modelThinkingLevels": { "openai/gpt-5.1": "high" }
        }));

        let selected = select(
            &registry,
            &settings,
            &Selection {
                provider: None,
                model: Some("gpt-5.1:medium"),
                models: None,
                thinking: Some(ThinkingLevel::Minimal),
            },
        )
        .unwrap();
        assert_eq!(
            selected.thinking,
            ThinkingLevel::Minimal,
            "--thinking wins over the suffix and settings"
        );

        let selected = select(
            &registry,
            &settings,
            &Selection {
                provider: None,
                model: Some("gpt-5.1:medium"),
                models: None,
                thinking: None,
            },
        )
        .unwrap();
        assert_eq!(
            selected.thinking,
            ThinkingLevel::Medium,
            "the suffix wins over modelThinkingLevels"
        );

        let selected = select(
            &registry,
            &settings,
            &Selection {
                provider: None,
                model: Some("gpt-5.1"),
                models: None,
                thinking: None,
            },
        )
        .unwrap();
        assert_eq!(selected.thinking, ThinkingLevel::High);
    }

    #[test]
    fn resolves_fuzzy_matches_by_id_name_or_qualified_id() {
        let registry = two_provider_registry();
        assert_eq!(
            select_with(&registry, &Settings::default(), "GPT-5.1 MINI").unwrap(),
            "openai/gpt-5.1-mini"
        );
        assert_eq!(
            select_with(&registry, &Settings::default(), "llama").unwrap(),
            "local/llama3"
        );
        assert_eq!(
            select_with(&registry, &Settings::default(), "openai/gpt").unwrap_err(),
            "picro: config: multiple models match --model 'openai/gpt': openai/gpt-5.1, openai/gpt-5.1-mini; use a more specific pattern"
        );
    }

    #[test]
    fn reports_when_nothing_matches() {
        let registry = two_provider_registry();
        let err = select_with(&registry, &Settings::default(), "claude").unwrap_err();
        assert!(err.contains("no model matches --model 'claude'"));
        assert!(err.contains("openai/gpt-5.1"));
    }

    #[test]
    fn ambiguous_bare_ids_prefer_the_provider_with_credentials() {
        let registry = registry(
            r#"{
                "providers": {
                    "alpha": {
                        "baseUrl": "http://alpha/v1",
                        "api": "openai-completions",
                        "models": [{ "id": "shared" }]
                    },
                    "beta": {
                        "baseUrl": "http://beta/v1",
                        "api": "openai-completions",
                        "apiKey": "sk-beta",
                        "models": [{ "id": "shared" }]
                    }
                }
            }"#,
        );
        assert_eq!(
            select_with(&registry, &Settings::default(), "shared").unwrap(),
            "beta/shared"
        );
    }

    #[test]
    fn ambiguous_bare_ids_prefer_the_provider_with_an_environment_key() {
        let registry = registry(
            r#"{
                "providers": {
                    "alpha": {
                        "baseUrl": "http://alpha/v1",
                        "api": "openai-completions",
                        "models": [{ "id": "shared" }]
                    },
                    "gamma": {
                        "baseUrl": "http://gamma/v1",
                        "api": "openai-completions",
                        "models": [{ "id": "shared" }]
                    }
                }
            }"#,
        );

        // SAFETY: the variable name is unique to this test.
        unsafe { std::env::set_var("GAMMA_API_KEY", "sk-gamma") };
        let selected = select_with(&registry, &Settings::default(), "shared");
        unsafe { std::env::remove_var("GAMMA_API_KEY") };

        assert_eq!(selected.unwrap(), "gamma/shared");
    }

    #[test]
    fn ambiguous_bare_ids_without_credentials_ask_for_provider() {
        let registry = registry(
            r#"{
                "providers": {
                    "alpha": {
                        "baseUrl": "http://alpha/v1",
                        "api": "openai-completions",
                        "models": [{ "id": "shared" }]
                    },
                    "beta": {
                        "baseUrl": "http://beta/v1",
                        "api": "openai-completions",
                        "models": [{ "id": "shared" }]
                    }
                }
            }"#,
        );
        let err = select_with(&registry, &Settings::default(), "shared").unwrap_err();
        assert!(err.contains("multiple providers define model 'shared'"));
        assert!(err.contains("use --provider"));
    }

    #[test]
    fn provider_hint_restricts_the_lookup() {
        let registry = two_provider_registry();
        let selected = select(
            &registry,
            &Settings::default(),
            &Selection {
                provider: Some("local"),
                model: Some("llama"),
                models: None,
                thinking: None,
            },
        )
        .unwrap();
        assert_eq!(selected.model.qualified_id(), "local/llama3");

        let err = select(
            &registry,
            &Settings::default(),
            &Selection {
                provider: Some("missing"),
                model: Some("llama"),
                models: None,
                thinking: None,
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("no models available for provider"));
    }

    #[test]
    fn uses_default_provider_and_default_model_from_settings() {
        let registry = two_provider_registry();
        let settings = settings_from(json!({
            "defaultProvider": "local",
            "defaultModel": "llama3"
        }));
        let selected = select(&registry, &settings, &Selection::default()).unwrap();
        assert_eq!(selected.model.qualified_id(), "local/llama3");
    }

    #[test]
    fn missing_default_model_is_a_config_error() {
        let registry = two_provider_registry();
        let settings = settings_from(json!({ "defaultModel": "nope" }));
        let err = select(&registry, &settings, &Selection::default()).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("settings.defaultModel 'nope'"));
    }

    #[test]
    fn auto_selects_a_unique_model() {
        let registry = registry(
            r#"{ "providers": { "local": {
                "baseUrl": "http://localhost/v1",
                "api": "openai-completions",
                "models": [{ "id": "only" }]
            } } }"#,
        );
        let selected = select(&registry, &Settings::default(), &Selection::default()).unwrap();
        assert_eq!(selected.model.qualified_id(), "local/only");
        assert_eq!(selected.thinking, ThinkingLevel::Off);
    }

    #[test]
    fn multiple_models_without_a_choice_is_a_config_error() {
        let registry = two_provider_registry();
        let err = select(&registry, &Settings::default(), &Selection::default()).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let message = err.to_string();
        assert!(message.contains("multiple models available"));
        assert!(message.contains("use --model"));
        assert!(message.contains("local/llama3"));
    }

    #[test]
    fn models_flag_filters_with_globs_and_provider_ids() {
        let registry = two_provider_registry();
        let settings = Settings::default();
        let candidates = filter_candidates(&registry, &settings, Some("openai/*")).unwrap();
        assert_eq!(
            candidates
                .iter()
                .map(|model| model.qualified_id())
                .collect::<Vec<_>>(),
            ["openai/gpt-5.1", "openai/gpt-5.1-mini"]
        );

        let candidates = filter_candidates(&registry, &settings, Some("gpt-5.1-mini")).unwrap();
        assert_eq!(candidates.len(), 1);

        let candidates = filter_candidates(&registry, &settings, Some("llama*, gpt-5.1")).unwrap();
        assert_eq!(
            candidates
                .iter()
                .map(|model| model.qualified_id())
                .collect::<Vec<_>>(),
            ["local/llama3", "openai/gpt-5.1"]
        );
    }

    #[test]
    fn enabled_models_filters_when_the_flag_is_absent() {
        let registry = two_provider_registry();
        let settings = settings_from(json!({ "enabledModels": ["local/*"] }));
        let candidates = filter_candidates(&registry, &settings, None).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].qualified_id(), "local/llama3");
    }

    #[test]
    fn models_flag_overrides_enabled_models() {
        let registry = two_provider_registry();
        let settings = settings_from(json!({ "enabledModels": ["local/*"] }));
        let candidates = filter_candidates(&registry, &settings, Some("openai/gpt-5.1")).unwrap();
        assert_eq!(candidates[0].qualified_id(), "openai/gpt-5.1");
    }

    #[test]
    fn empty_filters_are_config_errors() {
        let registry = two_provider_registry();
        let settings = settings_from(json!({ "enabledModels": ["nothing/*"] }));
        let err = filter_candidates(&registry, &settings, None).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("no models match enabledModels"));

        let err = filter_candidates(&registry, &Settings::default(), Some(" ")).unwrap_err();
        assert!(err.to_string().contains("--models requires at least one"));
    }

    #[test]
    fn select_applies_the_models_filter_before_matching() {
        let registry = two_provider_registry();
        let err = select(
            &registry,
            &Settings::default(),
            &Selection {
                provider: None,
                model: Some("llama3"),
                models: Some("openai/*"),
                thinking: None,
            },
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("no model matches --model 'llama3'")
        );
    }

    #[test]
    fn glob_matching_supports_star_and_question_mark() {
        assert!(glob_match("gpt-*", "gpt-5.1"));
        assert!(glob_match("gpt-?.*", "gpt-5.1"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("GPT-*", "gpt-5.1"));
        assert!(!glob_match("gpt-*", "claude"));
        assert!(!glob_match("gpt-5.1", "gpt-5.1-mini"));
        assert!(glob_match("openai/*", "openai/gpt-5.1"));
    }
}
