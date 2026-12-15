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
pub mod thinking;

/// Default base URL for the built-in `openai` provider.
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// Suffix appended to the sanitized provider ID to name its key variable.
const API_KEY_SUFFIX: &str = "_API_KEY";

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

/// The pi-shaped model object shared by `--list-models --mode json` and RPC.
pub fn to_json(model: &Model) -> Value {
    serde_json::json!({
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

impl Model {
    /// `provider/id`, the canonical name used in listings and errors.
    pub fn qualified_id(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    /// Whether the model or its provider declares credentials.
    ///
    /// A `models.json` key counts when it is a literal, a `!command`, or a set
    /// `$NAME`; the provider's `*_API_KEY` environment variable counts when it
    /// is set and non-empty. `auth.json` is probed separately once credentials
    /// are resolved.
    pub fn declares_credentials(&self) -> bool {
        self.declares_model_key() || provider_env_key(&self.provider).is_some()
    }

    /// Whether the `models.json` `apiKey` resolves to a non-empty value.
    ///
    /// `$NAME` counts only when the variable is set and non-empty; `!command`
    /// counts because it will be resolved lazily once credentials are needed.
    fn declares_model_key(&self) -> bool {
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

/// The environment variable consulted for a provider's API key.
///
/// `openai` → `OPENAI_API_KEY`, `my-local` → `MY_LOCAL_API_KEY`.
pub fn provider_env_var(provider_id: &str) -> String {
    let mut name = String::with_capacity(provider_id.len() + API_KEY_SUFFIX.len());
    for character in provider_id.chars() {
        if character.is_ascii_alphanumeric() {
            name.push(character.to_ascii_uppercase());
        } else {
            name.push('_');
        }
    }
    name.push_str(API_KEY_SUFFIX);
    name
}

/// The provider's environment credential, when set and non-empty.
fn provider_env_key(provider_id: &str) -> Option<String> {
    std::env::var(provider_env_var(provider_id))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, name: &str, api_key: Option<&str>) -> Model {
        let mut model = model_for("openai", api_key);
        model.id = id.into();
        model.name = name.into();
        model
    }

    fn model_for(provider: &str, api_key: Option<&str>) -> Model {
        Model {
            provider: provider.into(),
            id: "m".into(),
            name: "m".into(),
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
    fn provider_environment_variables_are_derived_from_the_id() {
        assert_eq!(provider_env_var("openai"), "OPENAI_API_KEY");
        assert_eq!(provider_env_var("openrouter"), "OPENROUTER_API_KEY");
        assert_eq!(provider_env_var("my-local"), "MY_LOCAL_API_KEY");
        assert_eq!(provider_env_var("a.b"), "A_B_API_KEY");
    }

    #[test]
    fn credential_declaration_covers_literals_and_lazy_values() {
        let provider = "picro-test-provider";
        assert!(!model_for(provider, None).declares_credentials());
        assert!(model_for(provider, Some("sk-literal")).declares_credentials());
        assert!(model_for(provider, Some("!secret-tool get key")).declares_credentials());
        assert!(!model_for(provider, Some("$PIRO_TEST_UNSET_VARIABLE")).declares_credentials());
        assert!(!model_for(provider, Some("")).declares_credentials());
    }

    #[test]
    fn credential_declaration_covers_the_provider_environment() {
        let provider = "picro-env-provider";
        assert!(!model_for(provider, None).declares_credentials());

        // SAFETY: the variable name is unique to this test.
        unsafe { std::env::set_var("PICRO_ENV_PROVIDER_API_KEY", "sk-env") };
        assert!(model_for(provider, None).declares_credentials());
        unsafe { std::env::remove_var("PICRO_ENV_PROVIDER_API_KEY") };
    }
}
