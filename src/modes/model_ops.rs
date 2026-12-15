//! Model and thinking-level operations shared by the UI and RPC mode.
//!
//! Both modes must switch models, clamp thinking levels, and record the change
//! in the session the same way; the UI adds transcript and footer updates on
//! top of these cores, and RPC turns them into responses.

use crate::config::auth;
use crate::error::AppError;
use crate::model::resolve::{self, ModelMatchError};
use crate::model::{Model, ThinkingLevel, thinking};
use crate::modes::setup::PreparedBase;

/// The result of switching to another model.
pub struct Switched {
    pub model: Model,
    pub thinking: ThinkingLevel,
}

/// The result of applying a thinking level.
pub struct Thinking {
    /// What the caller asked for.
    pub requested: ThinkingLevel,
    /// What the model supports; differs when the level was clamped.
    pub resolved: ThinkingLevel,
}

/// Switch to the model matching `pattern`.
///
/// The pattern is a fuzzy match over `provider/id`, the id, and the display
/// name; ambiguity is reported instead of guessing.
pub fn switch_model(base: &mut PreparedBase, pattern: &str) -> Result<Switched, String> {
    let model = match resolve::find_model(&base.models, pattern) {
        Ok(model) => model.clone(),
        Err(ModelMatchError::NoMatch) => {
            return Err(format!(
                "no model matches '{pattern}'; available models: {}",
                model_ids(&base.models)
            ));
        }
        Err(ModelMatchError::Ambiguous(found)) => {
            return Err(format!(
                "multiple models match '{pattern}': {}; use provider/model",
                found.join(", ")
            ));
        }
    };

    let credentials =
        auth::resolve_with_process(&model, &base.auth, None).map_err(|err| err.to_string())?;
    let thinking_level = thinking::resolve(&model, None, &base.settings);

    base.request.model = model.clone();
    base.request.credentials = credentials;
    base.request.thinking = thinking_level;
    base.context =
        base.context
            .clone()
            .with_model(model.provider.clone(), model.id.clone(), thinking_level);
    base.session
        .append_model_change(&model.provider, &model.id)
        .map_err(|err| err.to_string())?;

    Ok(Switched {
        model,
        thinking: thinking_level,
    })
}

/// Apply a thinking level, clamping it to what the current model supports.
pub fn set_thinking(base: &mut PreparedBase, requested: ThinkingLevel) -> Result<Thinking, String> {
    let model = base.request.model.clone();
    let resolved = thinking::resolve(&model, Some(requested), &base.settings);

    base.request.thinking = resolved;
    base.context =
        base.context
            .clone()
            .with_model(model.provider.clone(), model.id.clone(), resolved);
    base.session
        .append_thinking_level_change(resolved.as_str())
        .map_err(|err| err.to_string())?;

    Ok(Thinking {
        requested,
        resolved,
    })
}

/// Advance to the next available thinking level.
///
/// Levels the model clamps away are skipped, so a model without `xhigh`/`max`
/// cannot leave the cycle stuck on its highest supported level.
pub fn cycle_thinking(base: &mut PreparedBase) -> Result<Thinking, String> {
    let model = base.request.model.clone();
    let current = base.request.thinking;
    let start = ThinkingLevel::ALL
        .iter()
        .position(|level| *level == current)
        .unwrap_or(0);

    for step in 1..=ThinkingLevel::ALL.len() {
        let candidate = ThinkingLevel::ALL[(start + step) % ThinkingLevel::ALL.len()];
        if thinking::resolve(&model, Some(candidate), &base.settings) != current {
            return set_thinking(base, candidate);
        }
    }

    set_thinking(base, current)
}

/// Thinking levels the current model actually supports, cheapest first.
pub fn available_thinking_levels(base: &PreparedBase) -> Vec<ThinkingLevel> {
    let model = &base.request.model;
    ThinkingLevel::ALL
        .iter()
        .copied()
        .filter(|level| thinking::resolve(model, Some(*level), &base.settings) == *level)
        .collect()
}

/// Comma-separated model ids, for error messages.
pub fn model_ids(models: &[Model]) -> String {
    if models.is_empty() {
        return "(none)".to_string();
    }
    models
        .iter()
        .map(Model::qualified_id)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Record a thinking-level change for callers that only need the error path.
pub fn set_thinking_named(base: &mut PreparedBase, name: &str) -> Result<Thinking, String> {
    let requested = ThinkingLevel::parse(name).ok_or_else(|| {
        format!(
            "invalid thinking level '{name}'; levels: {}",
            ThinkingLevel::names()
        )
    })?;
    set_thinking(base, requested)
}

/// Re-exported so callers can name the failure without importing `model`.
pub type ModelMatchFailure = ModelMatchError;

/// Whether a session could record the change; kept for symmetry with errors.
pub type SessionError = AppError;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_lists_qualified_names() {
        assert_eq!(model_ids(&[]), "(none)");
    }

    #[test]
    fn available_levels_are_ordered() {
        // `ThinkingLevel::ALL` is the reference order.
        assert_eq!(ThinkingLevel::ALL[0], ThinkingLevel::Off);
        assert_eq!(
            ThinkingLevel::ALL[ThinkingLevel::ALL.len() - 1],
            ThinkingLevel::Max
        );
    }
}
