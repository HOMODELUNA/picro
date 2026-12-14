//! `--list-models` output: one line per model, or a JSON array with
//! `--mode json` (a picro extension; pi has no JSON listing format).

use std::io::Write;

use serde_json::json;

use crate::error::AppError;
use crate::model::Model;

/// Write the model listing.
///
/// Text output is `provider/id`, optionally followed by `(name)`. JSON output
/// is a compact array; stdout carries nothing but that array.
pub fn write(
    out: &mut impl Write,
    models: &[&Model],
    search: &str,
    json: bool,
) -> Result<(), AppError> {
    let selected = models
        .iter()
        .copied()
        .filter(|model| matches_search(model, search))
        .collect::<Vec<_>>();

    if json {
        let entries = selected
            .iter()
            .map(|model| entry(model))
            .collect::<Vec<_>>();
        let text = serde_json::to_string(&entries)
            .map_err(|err| AppError::runtime(format!("cannot encode model list: {err}")))?;
        writeln!(out, "{text}")
            .map_err(|err| AppError::runtime(format!("cannot write model list: {err}")))?;
        return Ok(());
    }

    for model in selected {
        match model.display_name() {
            Some(name) => writeln!(out, "{} ({name})", model.qualified_id()),
            None => writeln!(out, "{}", model.qualified_id()),
        }
        .map_err(|err| AppError::runtime(format!("cannot write model list: {err}")))?;
    }

    Ok(())
}

fn matches_search(model: &Model, search: &str) -> bool {
    if search.is_empty() {
        return true;
    }
    let needle = search.to_lowercase();
    model.qualified_id().to_lowercase().contains(&needle)
        || model.id.to_lowercase().contains(&needle)
        || model.name.to_lowercase().contains(&needle)
}

fn entry(model: &Model) -> serde_json::Value {
    json!({
        "provider": model.provider,
        "id": model.id,
        "name": model.name,
        "api": model.api.as_str(),
        "baseUrl": model.base_url,
        "reasoning": model.reasoning,
        "contextWindow": model.context_window,
        "maxTokens": model.max_tokens,
        "input": model.input,
        "cost": {
            "input": model.cost.input,
            "output": model.cost.output,
            "cacheRead": model.cost.cache_read,
            "cacheWrite": model.cost.cache_write,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Diagnostics, parse_registry};
    use crate::model::registry::Registry;

    fn registry() -> Registry {
        let mut diagnostics = Diagnostics::new();
        parse_registry(
            r#"{
                "providers": {
                    "openai": {
                        "models": [
                            { "id": "gpt-5.1", "name": "GPT-5.1" },
                            { "id": "plain" }
                        ]
                    }
                }
            }"#,
            &mut diagnostics,
        )
        .unwrap()
    }

    fn render(registry: &Registry, search: &str, json: bool) -> String {
        let models = registry.models().iter().collect::<Vec<_>>();
        let mut out = Vec::new();
        write(&mut out, &models, search, json).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn text_lists_provider_ids_with_optional_names() {
        let registry = registry();
        assert_eq!(
            render(&registry, "", false),
            "openai/gpt-5.1 (GPT-5.1)\nopenai/plain\n"
        );
    }

    #[test]
    fn text_search_filters_case_insensitively() {
        let registry = registry();
        assert_eq!(render(&registry, "PLAIN", false), "openai/plain\n");
        assert_eq!(render(&registry, "missing", false), "");
    }

    #[test]
    fn json_output_is_an_array_of_objects() {
        let registry = registry();
        let output = render(&registry, "", true);
        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(
            parsed,
            json!([
                {
                    "provider": "openai",
                    "id": "gpt-5.1",
                    "name": "GPT-5.1",
                    "api": "openai-completions",
                    "baseUrl": "https://api.openai.com/v1",
                    "reasoning": false,
                    "contextWindow": 128000,
                    "maxTokens": 16384,
                    "input": ["text"],
                    "cost": { "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0 }
                },
                {
                    "provider": "openai",
                    "id": "plain",
                    "name": "plain",
                    "api": "openai-completions",
                    "baseUrl": "https://api.openai.com/v1",
                    "reasoning": false,
                    "contextWindow": 128000,
                    "maxTokens": 16384,
                    "input": ["text"],
                    "cost": { "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0 }
                }
            ])
        );
    }

    #[test]
    fn json_output_is_a_single_line_and_never_empty() {
        let registry = registry();
        let output = render(&registry, "missing", true);
        assert_eq!(output, "[]\n");
    }
}
