//! The resolved set of providers and models built from `models.json`.

use std::collections::BTreeMap;

use crate::model::{Model, Provider};

/// Providers and models available for this run.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    providers: BTreeMap<String, Provider>,
    models: Vec<Model>,
}

impl Registry {
    pub fn new(providers: BTreeMap<String, Provider>, models: Vec<Model>) -> Self {
        Self { providers, models }
    }

    /// Models in declaration order (providers sorted by ID).
    pub fn models(&self) -> &[Model] {
        &self.models
    }

    pub fn providers(&self) -> &BTreeMap<String, Provider> {
        &self.providers
    }

    pub fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.get(id)
    }

    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }

    /// `provider/id` for every model, in registry order.
    pub fn available_ids(&self) -> Vec<String> {
        self.models
            .iter()
            .map(Model::qualified_id)
            .collect::<Vec<_>>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_registry_reports_no_models() {
        let registry = Registry::default();
        assert!(registry.is_empty());
        assert_eq!(registry.available_ids(), Vec::<String>::new());
        assert!(registry.provider("openai").is_none());
    }
}
