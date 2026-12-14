//! Thinking level resolution and capability clamping (spec section 6.5).
//!
//! Resolution priority, highest first:
//!
//! 1. `--thinking` (`Selection.thinking`).
//! 2. The `:<level>` suffix on `--model` / `settings.defaultModel`.
//! 3. `settings.modelThinkingLevels["provider/id"]`.
//! 4. `settings.defaultThinkingLevel`.
//! 5. `medium`.
//!
//! The result is then clamped to what the model supports: `reasoning: false`
//! forces `off`, a `thinkingLevelMap` value of `null` makes that level
//! unavailable, and `xhigh`/`max` are only selectable when the map maps them to
//! a string. An unavailable request falls back to the nearest cheaper available
//! level, or `off`.

use crate::config::settings::Settings;
use crate::model::{Model, ThinkingLevel};

/// The level used when nothing else specifies one.
pub const DEFAULT_LEVEL: ThinkingLevel = ThinkingLevel::Medium;

/// Levels that are available without an explicit `thinkingLevelMap` entry.
const IMPLICIT_LEVELS: [ThinkingLevel; 4] = [
    ThinkingLevel::Minimal,
    ThinkingLevel::Low,
    ThinkingLevel::Medium,
    ThinkingLevel::High,
];

/// Resolve the effective thinking level for `model`.
///
/// `requested` carries the highest-priority input: `--thinking` when present,
/// otherwise the `:<level>` suffix of the model pattern.
pub fn resolve(
    model: &Model,
    requested: Option<ThinkingLevel>,
    settings: &Settings,
) -> ThinkingLevel {
    let level = requested
        .or_else(|| {
            settings
                .model_thinking_levels
                .get(&model.qualified_id())
                .copied()
                .flatten()
        })
        .or(settings.default_thinking_level)
        .unwrap_or(DEFAULT_LEVEL);

    clamp(model, level)
}

/// Clamp `requested` down to the closest level the model supports.
fn clamp(model: &Model, requested: ThinkingLevel) -> ThinkingLevel {
    if !model.reasoning {
        return ThinkingLevel::Off;
    }

    let requested_index = ThinkingLevel::ALL
        .iter()
        .position(|level| *level == requested)
        .unwrap_or(ThinkingLevel::ALL.len() - 1);

    ThinkingLevel::ALL[..=requested_index]
        .iter()
        .rev()
        .copied()
        .find(|level| is_available(model, *level))
        .unwrap_or(ThinkingLevel::Off)
}

/// Whether `model` can run at `level`.
fn is_available(model: &Model, level: ThinkingLevel) -> bool {
    if level == ThinkingLevel::Off {
        return true;
    }
    match model.thinking_level_map.get(level.as_str()) {
        Some(mapped) => mapped.is_some(),
        None => IMPLICIT_LEVELS.contains(&level),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Api, Compat, Cost};
    use std::collections::BTreeMap;

    fn model(reasoning: bool, map: &[(&str, Option<&str>)]) -> Model {
        Model {
            provider: "local".to_string(),
            id: "m".to_string(),
            name: "m".to_string(),
            api: Api::OpenAiCompletions,
            base_url: "http://localhost/v1".to_string(),
            api_key: None,
            headers: BTreeMap::new(),
            auth_header: None,
            reasoning,
            thinking_level_map: map
                .iter()
                .map(|(level, value)| (level.to_string(), value.map(str::to_string)))
                .collect(),
            input: vec!["text".to_string()],
            cost: Cost::default(),
            context_window: 128_000,
            max_tokens: 16_384,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn settings(value: serde_json::Value) -> Settings {
        let mut diagnostics = crate::config::Diagnostics::new();
        crate::config::settings::parse(&value, &mut diagnostics).unwrap()
    }

    #[test]
    fn priority_is_request_then_settings_then_default() {
        let model = model(true, &[]);
        let configured = settings(serde_json::json!({
            "defaultThinkingLevel": "low",
            "modelThinkingLevels": { "local/m": "high" }
        }));

        assert_eq!(
            resolve(&model, Some(ThinkingLevel::Minimal), &configured),
            ThinkingLevel::Minimal,
            "--thinking wins over the suffix and settings"
        );
        assert_eq!(
            resolve(&model, Some(ThinkingLevel::Medium), &configured),
            ThinkingLevel::Medium,
            "the :<level> suffix wins over settings"
        );
        assert_eq!(
            resolve(&model, None, &configured),
            ThinkingLevel::High,
            "modelThinkingLevels wins over defaultThinkingLevel"
        );

        let default_only = settings(serde_json::json!({ "defaultThinkingLevel": "low" }));
        assert_eq!(resolve(&model, None, &default_only), ThinkingLevel::Low);
        assert_eq!(
            resolve(&model, None, &Settings::default()),
            ThinkingLevel::Medium
        );
    }

    #[test]
    fn a_null_model_setting_is_not_an_override() {
        let model = model(true, &[]);
        let configured = settings(serde_json::json!({
            "defaultThinkingLevel": "low",
            "modelThinkingLevels": { "local/m": null }
        }));
        assert_eq!(resolve(&model, None, &configured), ThinkingLevel::Low);
    }

    #[test]
    fn non_reasoning_models_are_forced_off() {
        let model = model(false, &[]);
        assert_eq!(
            resolve(&model, Some(ThinkingLevel::Max), &Settings::default()),
            ThinkingLevel::Off
        );
        assert_eq!(
            resolve(&model, None, &Settings::default()),
            ThinkingLevel::Off
        );
    }

    #[test]
    fn xhigh_and_max_require_a_string_mapping() {
        let unmapped = model(true, &[]);
        assert_eq!(
            resolve(&unmapped, Some(ThinkingLevel::Xhigh), &Settings::default()),
            ThinkingLevel::High
        );
        assert_eq!(
            resolve(&unmapped, Some(ThinkingLevel::Max), &Settings::default()),
            ThinkingLevel::High
        );

        let mapped = model(true, &[("xhigh", Some("xhigh")), ("max", Some("max"))]);
        assert_eq!(
            resolve(&mapped, Some(ThinkingLevel::Xhigh), &Settings::default()),
            ThinkingLevel::Xhigh
        );
        assert_eq!(
            resolve(&mapped, Some(ThinkingLevel::Max), &Settings::default()),
            ThinkingLevel::Max
        );
    }

    #[test]
    fn null_levels_clamp_down_to_the_nearest_available_level() {
        let model = model(true, &[("high", None), ("medium", None)]);
        assert_eq!(
            resolve(&model, Some(ThinkingLevel::High), &Settings::default()),
            ThinkingLevel::Low
        );
        assert_eq!(
            resolve(&model, Some(ThinkingLevel::Medium), &Settings::default()),
            ThinkingLevel::Low
        );
        assert_eq!(
            resolve(&model, Some(ThinkingLevel::Minimal), &Settings::default()),
            ThinkingLevel::Minimal,
            "available levels are kept"
        );
    }

    #[test]
    fn no_available_level_falls_back_to_off() {
        let model = model(
            true,
            &[
                ("minimal", None),
                ("low", None),
                ("medium", None),
                ("high", None),
            ],
        );
        assert_eq!(
            resolve(&model, Some(ThinkingLevel::High), &Settings::default()),
            ThinkingLevel::Off
        );
    }
}
