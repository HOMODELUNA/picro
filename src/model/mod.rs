//! Model and provider domain types.
//!
//! A `Provider` is a configured endpoint (`models.json` provider entry). A
//! `Model` is one selectable model, resolved against its provider defaults, so
//! downstream code never has to re-read the raw JSON.

use std::collections::BTreeMap;

use clap::ValueEnum;
use serde_json::Value;

pub mod registry;
pub mod resolve;

/// Default base URL for the built-in `openai` provider.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// The only provider API implemented by v1.
pub const OPENAI_COMPLETIONS: &str = "openai-completions";

/// The provider API that v1 recognizes but skips.
pub const ANTHROPIC_MESSAGES: &str = "anthropic-messages";

/// Thinking levels accepted by `--thinking` and `:<level>` model suffixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ThinkingLevel {
    /// All levels, from cheapest to most expensive.
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Xhigh,
        Self::Max,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Parse a level name; unknown names return `None`.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == value)
    }

    /// Comma-separated level names, for error messages.
    pub fn names() -> String {
        Self::ALL
            .iter()
            .map(|level| level.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Provider wire API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    OpenAiCompletions,
    AnthropicMessages,
}

impl Api {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompletions => OPENAI_COMPLETIONS,
            Self::AnthropicMessages => ANTHROPIC_MESSAGES,
        }
    }
}

/// Per-provider/per-model compatibility switches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compat {
    pub supports_developer_role: Option<bool>,
    pub requires_non_null_assistant_content: Option<bool>,
    pub requires_assistant_after_tool_result: Option<bool>,
    pub requires_tool_result_name: Option<bool>,
    pub supports_usage_in_streaming: Option<bool>,
    pub supports_finish_reason: Option<bool>,
    pub max_tokens_field: Option<String>,
    pub thinking_format: Option<String>,
}

impl Compat {
    /// Overlay `other` on top of `self`, field by field.
    pub fn merged_with(&self, other: &Self) -> Self {
        Self {
            supports_developer_role: other
                .supports_developer_role
                .or(self.supports_developer_role),
            requires_non_null_assistant_content: other
                .requires_non_null_assistant_content
                .or(self.requires_non_null_assistant_content),
            requires_assistant_after_tool_result: other
                .requires_assistant_after_tool_result
                .or(self.requires_assistant_after_tool_result),
            requires_tool_result_name: other
                .requires_tool_result_name
                .or(self.requires_tool_result_name),
            supports_usage_in_streaming: other
                .supports_usage_in_streaming
                .or(self.supports_usage_in_streaming),
            supports_finish_reason: other.supports_finish_reason.or(self.supports_finish_reason),
            max_tokens_field: other
                .max_tokens_field
                .clone()
                .or_else(|| self.max_tokens_field.clone()),
            thinking_format: other
                .thinking_format
                .clone()
                .or_else(|| self.thinking_format.clone()),
        }
    }
}

/// Model cost in USD per million tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Cost {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

/// A configured provider endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct Provider {
    pub id: String,
    pub name: Option<String>,
    pub base_url: String,
    pub api: Api,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// `None` keeps the OpenAI-compatible default (send `Authorization`);
    /// `Some(false)` disables the Authorization header.
    pub auth_header: Option<bool>,
    pub compat: Compat,
}

/// A selectable model, with provider defaults already applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub api: Api,
    pub base_url: String,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// See [`Provider::auth_header`].
    pub auth_header: Option<bool>,
    pub reasoning: bool,
    pub thinking_level_map: BTreeMap<String, Option<String>>,
    pub input: Vec<String>,
    pub cost: Cost,
    pub context_window: u64,
    pub max_tokens: u64,
    pub compat: Compat,
    pub sampling_params: Option<Value>,
    pub sampling_params_by_thinking_level: Option<Value>,
}

impl Model {
    /// `provider/id`, the canonical name used in listings and errors.
    pub fn qualified_id(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    /// Whether the model entry itself declares credentials.
    ///
    /// `$NAME` counts only when the variable is set and non-empty; `!command`
    /// counts because it will be resolved lazily once credentials are needed.
    pub fn declares_credentials(&self) -> bool {
        match self.api_key.as_deref() {
            None => false,
            Some(value) => {
                if let Some(name) = value.strip_prefix('$') {
                    std::env::var_os(name).is_some_and(|value| !value.is_empty())
                } else {
                    !value.is_empty()
                }
            }
        }
    }

    /// Display label: `name` when it differs from `id`.
    pub fn display_name(&self) -> Option<&str> {
        (self.name != self.id).then_some(self.name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, name: &str, api_key: Option<&str>) -> Model {
        Model {
            provider: "openai".into(),
            id: id.into(),
            name: name.into(),
            api: Api::OpenAiCompletions,
            base_url: OPENAI_BASE_URL.into(),
            api_key: api_key.map(str::to_string),
            headers: BTreeMap::new(),
            auth_header: None,
            reasoning: false,
            thinking_level_map: BTreeMap::new(),
            input: vec!["text".into()],
            cost: Cost::default(),
            context_window: 128000,
            max_tokens: 16384,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    #[test]
    fn thinking_levels_round_trip() {
        for level in ThinkingLevel::ALL {
            assert_eq!(ThinkingLevel::parse(level.as_str()), Some(level));
        }
        assert_eq!(ThinkingLevel::parse("ultra"), None);
        assert_eq!(
            ThinkingLevel::names(),
            "off, minimal, low, medium, high, xhigh, max"
        );
    }

    #[test]
    fn compat_merges_field_by_field() {
        let base = Compat {
            supports_developer_role: Some(true),
            max_tokens_field: Some("max_tokens".into()),
            ..Compat::default()
        };
        let overlay = Compat {
            supports_developer_role: Some(false),
            thinking_format: Some("openrouter".into()),
            ..Compat::default()
        };
        let merged = base.merged_with(&overlay);
        assert_eq!(merged.supports_developer_role, Some(false));
        assert_eq!(merged.max_tokens_field.as_deref(), Some("max_tokens"));
        assert_eq!(merged.thinking_format.as_deref(), Some("openrouter"));
    }

    #[test]
    fn qualified_id_and_display_name() {
        let named = model("gpt-5.1", "GPT-5.1", None);
        assert_eq!(named.qualified_id(), "openai/gpt-5.1");
        assert_eq!(named.display_name(), Some("GPT-5.1"));

        let unnamed = model("gpt-5.1", "gpt-5.1", None);
        assert_eq!(unnamed.display_name(), None);
    }

    #[test]
    fn credential_declaration_covers_literals_and_lazy_values() {
        assert!(!model("m", "m", None).declares_credentials());
        assert!(model("m", "m", Some("sk-literal")).declares_credentials());
        assert!(model("m", "m", Some("!secret-tool get key")).declares_credentials());
        assert!(!model("m", "m", Some("$PIRO_TEST_UNSET_VARIABLE")).declares_credentials());
        assert!(!model("m", "m", Some("")).declares_credentials());
    }
}
