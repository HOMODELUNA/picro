//! The context/status line (spec sections 11.2 and 11.6).
//!
//! The line is pure formatting so it can be snapshot-tested with known model
//! metadata and usage numbers.

use crate::model::Model;
use crate::provider::Message;
use crate::session::SessionUsage;
pub use crate::session::compaction::estimate_context_tokens;

/// Everything shown in the status line.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub provider: String,
    pub model: String,
    pub context_window: u64,
    pub context_tokens: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: f64,
    pub running: bool,
}

impl Status {
    pub fn new(model: &Model) -> Self {
        Self {
            provider: model.provider.clone(),
            model: model.id.clone(),
            context_window: model.context_window,
            context_tokens: 0,
            input: 0,
            output: 0,
            cache_read: 0,
            cache_write: 0,
            cost: 0.0,
            running: false,
        }
    }

    pub fn label(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }

    /// Update the model identity without resetting cumulative usage.
    pub fn set_model(&mut self, model: &Model) {
        self.provider = model.provider.clone();
        self.model = model.id.clone();
        self.context_window = model.context_window;
    }

    /// Estimated context tokens for the next request, capped to the model's
    /// window for the percentage.
    pub fn set_context(&mut self, messages: &[Message]) {
        self.context_tokens = estimate_context_tokens(messages);
    }

    /// Copy the session's cumulative usage and cost.
    pub fn set_usage(&mut self, usage: &SessionUsage) {
        self.input = usage.input;
        self.output = usage.output;
        self.cache_read = usage.cache_read;
        self.cache_write = usage.cache_write;
        self.cost = usage.cost.total;
    }

    /// The status line, e.g.
    /// `[openai/gpt-5.1 · ctx 12% · 1.2k in / 300 out · $0.004]`.
    pub fn line(&self) -> String {
        let percent = self
            .context_tokens
            .saturating_mul(100)
            .checked_div(self.context_window)
            .unwrap_or(0)
            .min(100);
        format!(
            "[{} · ctx {}% · {} in / {} out · {}]",
            self.label(),
            percent,
            format_tokens(self.input),
            format_tokens(self.output),
            format_cost(self.cost),
        )
    }

    /// The status line plus the running hint while an agent turn is active.
    pub fn display_line(&self) -> String {
        if self.running {
            format!("{} running… (Esc to abort)", self.line())
        } else {
            self.line()
        }
    }
}

/// Compact token count: `300`, `1.2k`, `1.2m`.
pub fn format_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 1_000_000 {
        trim_zero(tokens as f64 / 1_000.0, 'k')
    } else {
        trim_zero(tokens as f64 / 1_000_000.0, 'm')
    }
}

fn trim_zero(value: f64, suffix: char) -> String {
    let text = format!("{value:.1}");
    let text = text.strip_suffix(".0").unwrap_or(&text);
    format!("{text}{suffix}")
}

/// Three decimal places for normal costs, more for very small amounts.
pub fn format_cost(cost: f64) -> String {
    if cost > 0.0 && cost < 0.001 {
        format!("${cost:.5}")
    } else {
        format!("${cost:.3}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Api, Compat, Cost};

    fn model() -> Model {
        Model {
            provider: "openai".to_string(),
            id: "gpt-5.1".to_string(),
            name: "GPT-5.1".to_string(),
            api: Api::OpenAiCompletions,
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key: None,
            headers: Default::default(),
            auth_header: None,
            reasoning: false,
            thinking_level_map: Default::default(),
            input: vec!["text".to_string()],
            cost: Cost::default(),
            context_window: 10_000,
            max_tokens: 100,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    #[test]
    fn formats_the_status_line_from_known_values() {
        let mut status = Status::new(&model());
        status.context_tokens = 1_200;
        status.input = 1_200;
        status.output = 300;
        status.cost = 0.004;
        assert_eq!(
            status.line(),
            "[openai/gpt-5.1 · ctx 12% · 1.2k in / 300 out · $0.004]"
        );
    }

    #[test]
    fn setting_a_model_keeps_cumulative_usage() {
        let mut status = Status::new(&model());
        status.input = 42;
        status.output = 7;
        status.cache_read = 3;
        status.cache_write = 5;
        status.cost = 0.5;
        let mut next = model();
        next.provider = "local".to_string();
        next.id = "other".to_string();
        next.context_window = 20_000;

        status.set_model(&next);

        assert_eq!(status.label(), "local/other");
        assert_eq!(status.context_window, 20_000);
        assert_eq!(status.input, 42);
        assert_eq!(status.output, 7);
        assert_eq!(status.cache_read, 3);
        assert_eq!(status.cache_write, 5);
        assert_eq!(status.cost, 0.5);
    }

    #[test]
    fn usage_copies_cache_tokens_for_the_footer() {
        let mut status = Status::new(&model());
        status.set_usage(&SessionUsage {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
            total_tokens: 10,
            cost: crate::session::SessionCost::default(),
        });
        assert_eq!(status.input, 1);
        assert_eq!(status.output, 2);
        assert_eq!(status.cache_read, 3);
        assert_eq!(status.cache_write, 4);
        // The inline status line keeps its v1 format (spec 11.6).
        assert_eq!(
            status.line(),
            "[openai/gpt-5.1 · ctx 0% · 1 in / 2 out · $0.000]"
        );
    }

    #[test]
    fn running_hint_is_appended() {
        let mut status = Status::new(&model());
        status.running = true;
        assert!(status.display_line().contains("running… (Esc to abort)"));
        assert!(status.display_line().starts_with("[openai/gpt-5.1"));
    }

    #[test]
    fn context_percentage_handles_empty_and_tiny_windows() {
        let mut status = Status::new(&model());
        status.context_window = 0;
        status.context_tokens = 5;
        assert!(status.line().contains("ctx 0%"));

        status.context_window = 10;
        status.context_tokens = 1_000;
        assert!(status.line().contains("ctx 100%"));
    }

    #[test]
    fn token_and_cost_formatting() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(300), "300");
        assert_eq!(format_tokens(1_200), "1.2k");
        assert_eq!(format_tokens(1_000), "1k");
        assert_eq!(format_tokens(2_000_000), "2m");
        assert_eq!(format_cost(0.0), "$0.000");
        assert_eq!(format_cost(0.004), "$0.004");
        assert_eq!(format_cost(0.0004), "$0.00040");
    }

    #[test]
    fn context_tokens_cover_every_message_kind() {
        let messages = vec![
            Message::System {
                content: "abcd".to_string(),
            },
            Message::User {
                content: "abcd".to_string(),
            },
            Message::Assistant {
                content: Some("abcd".to_string()),
                tool_calls: Vec::new(),
            },
            Message::ToolResult {
                tool_call_id: "1".to_string(),
                name: "read".to_string(),
                content: "abcd".to_string(),
                is_error: false,
            },
        ];
        assert_eq!(estimate_context_tokens(&messages), 5);
    }
}
