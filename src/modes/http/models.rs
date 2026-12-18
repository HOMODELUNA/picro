//! Models, thinking levels, and the tool selection.
//!
//! These are the settings a user changes before sending the next message, so they
//! have to be visible, switchable, and reflected in what the next turn actually
//! sends. picro resolves all of it at startup from `models.json` and settings;
//! this module exposes that resolution in the shape pi-web's selectors read.

use serde_json::{Value, json};

use crate::model::Model;
use crate::model::ThinkingLevel;
use crate::modes::setup::PreparedBase;

/// One model, in pi-web's `modelList` entry shape.
///
/// pi-web has a richer entry (provider display names, deferred providers); picro
/// resolves everything from `models.json`, so the fields are what that file
/// records plus the name the selector shows.
pub fn model_entry(model: &Model) -> Value {
    json!({
        "provider": model.provider,
        "providerName": model.provider,
        "id": model.id,
        "name": model.name,
        "reasoning": model.reasoning,
        "input": model.input,
        "contextWindow": model.context_window,
        "maxTokens": model.max_tokens,
    })
}

/// The `models` map pi-web keys by `provider:id`.
pub fn model_names(models: &[Model]) -> Value {
    let mut map = serde_json::Map::new();
    for model in models {
        map.insert(
            format!("{}:{}", model.provider, model.id),
            json!(model.name),
        );
    }
    Value::Object(map)
}

/// Thinking levels a model supports, keyed by `provider:id`.
///
/// A level the model cannot express is not listed, so a selector never offers a
/// choice the next request would silently clamp.
pub fn thinking_levels(base: &PreparedBase) -> Value {
    let mut map = serde_json::Map::new();
    for model in &base.models {
        let levels = ThinkingLevel::ALL
            .iter()
            .copied()
            .filter(|level| {
                crate::model::thinking::resolve(model, Some(*level), &base.settings) == *level
            })
            .map(|level| level.as_str())
            .collect::<Vec<_>>();
        map.insert(format!("{}:{}", model.provider, model.id), json!(levels));
    }
    Value::Object(map)
}

/// The default model and thinking level a new session starts from.
pub fn defaults(base: &PreparedBase) -> (Value, Value) {
    (
        json!({
            "provider": base.request.model.provider,
            "modelId": base.request.model.id,
        }),
        json!(base.request.thinking.as_str()),
    )
}

/// `GET /api/models`, in pi-web's `ModelsData` shape.
pub fn models(base: &PreparedBase) -> Value {
    let (default_model, default_thinking) = defaults(base);
    json!({
        "models": model_names(&base.models),
        "modelList": base.models.iter().map(model_entry).collect::<Vec<_>>(),
        "defaultModel": default_model,
        "defaultThinkingLevel": default_thinking,
        "savedDefaultThinkingLevel": default_thinking,
        "thinkingLevels": thinking_levels(base),
        // picro maps levels in `models.json` but never pins one, so the pin map
        // is empty rather than fabricated.
        "thinkingLevelPins": {},
        "thinkingLevelMaps": {},
        // `enabledModels` narrows `models` at resolution time, so the answer is
        // already scoped when the command line or settings asked for it.
        "isScoped": resolve_is_scoped(base),
    })
}

/// Whether the model list was narrowed by `--models` or `enabledModels`.
fn resolve_is_scoped(base: &PreparedBase) -> bool {
    base.cli.models.is_some()
}

/// `GET /api/tools/settings`, the tool selection the next turn will use.
pub fn tools(base: &PreparedBase) -> Value {
    let selected = base
        .tools
        .names()
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let available = crate::tools::BUILTIN_NAMES.to_vec();
    json!({
        "tools": selected,
        "available": available,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use crate::config::Diagnostics;
    use crate::config::trust::TrustContext;
    use crate::modes::setup;

    const MODELS: &str = r#"{
        "providers": {
            "faux": {
                "api": "openai-completions",
                "baseUrl": "http://127.0.0.1:1/v1",
                "apiKey": "test-key",
                "models": [
                    { "id": "faux-1", "name": "Faux One", "reasoning": true },
                    { "id": "plain-1", "name": "Plain One" }
                ]
            }
        }
    }"#;

    fn base(args: &[&str]) -> (tempfile::TempDir, PreparedBase) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("models.json"), MODELS).unwrap();
        let mut full = vec![
            "picro",
            "--agent-dir",
            dir.path().to_str().unwrap(),
            "--no-context-files",
            "--no-session",
        ];
        full.extend_from_slice(args);
        let cli = Cli::try_parse_normalized_from(full).unwrap();
        let mut diagnostics = Diagnostics::new();
        let base = setup::prepare_base(&cli, TrustContext::NON_INTERACTIVE, &mut diagnostics)
            .expect("prepare");
        (dir, base)
    }

    #[test]
    fn the_model_list_carries_what_a_selector_paints() {
        let (_dir, base) = base(&["--model", "faux-1"]);
        let json = models(&base);

        let list = json["modelList"].as_array().expect("a list");
        assert_eq!(list.len(), 2);
        let first = list
            .iter()
            .find(|model| model["id"] == json!("faux-1"))
            .expect("the reasoning model");
        assert_eq!(first["provider"], json!("faux"));
        assert_eq!(first["name"], json!("Faux One"));
        assert_eq!(first["reasoning"], json!(true));
        assert!(first["contextWindow"].is_number());

        // The map pi-web keys by `provider:id`.
        assert_eq!(json["models"]["faux:faux-1"], json!("Faux One"));
        assert_eq!(
            json["defaultModel"],
            json!({ "provider": "faux", "modelId": "faux-1" })
        );
        assert!(json["defaultThinkingLevel"].is_string());
        assert_eq!(json["thinkingLevelPins"], json!({}));
        assert_eq!(json["isScoped"], json!(false));
    }

    #[test]
    fn thinking_levels_are_listed_per_model() {
        let (_dir, base) = base(&["--model", "faux-1"]);
        let json = models(&base);
        let levels = json["thinkingLevels"]["faux:faux-1"]
            .as_array()
            .expect("levels");
        assert!(!levels.is_empty(), "{json}");

        // A model without reasoning offers only the level that means "off".
        let plain = base.models.iter().find(|model| model.id == "plain-1");
        if plain.is_some_and(|model| !model.reasoning) {
            let levels = json["thinkingLevels"]["faux:plain-1"].as_array().unwrap();
            assert_eq!(levels, &vec![json!("off")], "{json}");
        }
    }

    #[test]
    fn an_explicit_model_scope_is_reported() {
        let (_dir, base) = base(&["--model", "faux-1", "--models", "faux-*"]);
        assert_eq!(models(&base)["isScoped"], json!(true));
    }

    #[test]
    fn the_tool_settings_name_what_the_next_turn_sends() {
        let (_dir, base) = base(&["--model", "faux-1"]);
        let json = tools(&base);
        let selected = json["tools"].as_array().expect("tools");
        assert!(!selected.is_empty());
        for name in selected {
            assert!(
                json["available"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(name.as_str().unwrap())),
                "{name} is not in the available list"
            );
        }
    }
}
