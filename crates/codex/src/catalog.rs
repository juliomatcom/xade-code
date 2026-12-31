//! The models Codex offers: one list for each model provider in the user's config. The default
//! provider's comes with the preflight and the others after it, so a gateway that does not answer
//! never holds Codex back.

use std::collections::HashMap;
use std::sync::Arc;

use xade_core::{Effort, ModelOption};

use crate::models::{
    fallback_models, join_providers, ModelProviders, FALLBACK_MODEL_ID, OPENAI_PROVIDER,
};
use crate::provider::OwnCatalog;

const OTHER_MODEL_PROVIDER: &str = "Codex cannot move a started conversation to another model provider. Go back to a model of the one it started with, or start a new session with this model.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Not asked for since the last preflight.
    Waiting,
    /// Asked for in vain.
    Missing,
    Here,
}

/// What one model provider lists.
struct List {
    provider: String,
    state: State,
    /// Until the list is `Here`, what the provider had before the last preflight.
    models: Vec<ModelOption>,
    default_model: Option<String>,
}

#[derive(Default)]
pub struct Catalog {
    /// The last one that could be read.
    config: ModelProviders,
    /// The default model provider's first, then the others in the config's order.
    lists: Vec<List>,
    /// All the lists as one.
    models: Vec<ModelOption>,
    /// The model providers that list each id; the first one gets its new sessions.
    providers: HashMap<String, Vec<String>>,
    /// Codex's own catalog, which OpenAI's models need when the config has one for all.
    openai_catalog: Option<Arc<OwnCatalog>>,
    /// Display-only account label from `account/read`; never logged or persisted.
    pub account_label: Option<String>,
}

/// What a session's process has to know about its model. What is `None` is left to the user's
/// Codex config.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelRoute {
    /// The thinking levels of a listed model.
    pub efforts: Option<Vec<Effort>>,
    /// The model provider a new thread starts on.
    pub provider: Option<String>,
    /// The catalog that describes the model, when the config's own does not.
    pub catalog: Option<Arc<OwnCatalog>>,
}

impl Catalog {
    pub fn models(&self) -> Vec<ModelOption> {
        if self.models.is_empty() {
            fallback_models()
        } else {
            self.models.clone()
        }
    }

    pub fn default_model(&self) -> String {
        let default = self.lists.first().and_then(|l| l.default_model.clone());
        default
            .or_else(|| self.models.first().map(|m| m.id.clone()))
            .unwrap_or_else(|| FALLBACK_MODEL_ID.to_string())
    }

    /// Takes what a preflight read: the config's model providers, `None` when it could not be read
    /// (the last ones stay), and the default one's list. The other providers keep the models they
    /// had until their new lists come.
    pub fn checked(
        &mut self,
        config: Option<ModelProviders>,
        models: Vec<ModelOption>,
        default_model: Option<String>,
    ) {
        if let Some(config) = config {
            self.config = config;
        }
        let mut before = std::mem::take(&mut self.lists);
        let list = |provider: &String| {
            let old = before.iter().position(|l| l.provider == *provider);
            let old = old.map(|i| before.swap_remove(i));
            let (models, default_model) =
                old.map_or_else(Default::default, |l| (l.models, l.default_model));
            List {
                provider: provider.clone(),
                state: State::Waiting,
                models,
                default_model,
            }
        };
        let default = self.config.default.clone();
        let all = std::iter::once(&default).chain(&self.config.others);
        self.lists = all.map(list).collect();
        self.join();
        self.arrived(&default, models, default_model);
    }

    /// Takes `provider`'s list; whether it was one still to come. Codex answers with an empty list
    /// for a gateway that fails or does not answer, and one that is here is newer than any other
    /// on its way.
    pub fn arrived(
        &mut self,
        provider: &str,
        models: Vec<ModelOption>,
        default_model: Option<String>,
    ) -> bool {
        let list = self.lists.iter_mut().find(|l| l.provider == provider);
        let Some(list) = list.filter(|l| l.state != State::Here && !models.is_empty()) else {
            return false;
        };
        list.state = State::Here;
        list.models = models;
        list.default_model = default_model;
        self.join();
        true
    }

    /// Notes that `provider` was asked in vain; whether that is new since the last preflight.
    pub fn failed(&mut self, provider: &str) -> bool {
        let mut waiting = self.lists.iter_mut().filter(|l| l.state == State::Waiting);
        let Some(list) = waiting.find(|l| l.provider == provider) else {
            return false;
        };
        list.state = State::Missing;
        true
    }

    /// Leaves out a provider that has nothing to offer: OpenAI without a login.
    pub fn leave_out(&mut self, provider: &str) {
        self.lists.retain(|l| l.provider != provider);
        self.join();
    }

    /// Codex's own catalog, for OpenAI's models.
    pub fn set_openai_catalog(&mut self, catalog: Option<Arc<OwnCatalog>>) {
        self.openai_catalog = catalog;
    }

    pub fn one_catalog(&self) -> bool {
        self.config.one_catalog
    }

    pub fn is_default(&self, provider: &str) -> bool {
        self.lists.first().is_some_and(|l| l.provider == provider)
    }

    /// The model providers whose list is still to come.
    pub fn missing(&self) -> Vec<String> {
        let missing = self.lists.iter().filter(|l| l.state != State::Here);
        missing.map(|l| l.provider.clone()).collect()
    }

    pub fn is_missing_lists(&self) -> bool {
        self.lists.iter().any(|l| l.state != State::Here)
    }

    /// Whether a process for `model` can start knowing all it can about it. With no list that has
    /// it, that is when none is still to come; with work to do (`needed`), when each one had its
    /// chance.
    pub fn is_settled(&self, model: &str, needed: bool) -> bool {
        model.is_empty()
            || self.providers.contains_key(model)
            || !self.is_missing_lists()
            || (needed && self.lists.iter().all(|l| l.state != State::Waiting))
    }

    /// What a session of `model` needs. Only a new thread names its model provider: a started one
    /// keeps its own, which with an id listed twice may be either, and Codex refuses any other.
    pub fn route(&self, model: &str, resuming: bool) -> ModelRoute {
        let on = self.providers.get(model).map_or(&[][..], Vec::as_slice);
        let default = self.lists.first().map(|l| &l.provider);
        // Nothing needs naming when every model is the default provider's.
        let named = self.providers.values().any(|on| on.first() != default);
        let openai = match resuming {
            true => on == [OPENAI_PROVIDER],
            false => on.first().is_some_and(|p| p == OPENAI_PROVIDER),
        };
        ModelRoute {
            efforts: self
                .models
                .iter()
                .find(|m| m.id == model)
                .map(|m| m.effort_levels.clone()),
            provider: on.first().filter(|_| named && !resuming).cloned(),
            catalog: self.openai_catalog.clone().filter(|_| openai),
        }
    }

    /// What to tell when a turn of `model` fails on a thread of `provider`, which it cannot leave.
    /// `None` if that provider lists the model, or has not said what it lists.
    pub fn advice(&self, model: &str, provider: &str) -> Option<String> {
        let own = self.lists.iter().find(|l| l.provider == provider)?;
        let on = self.providers.get(model).map_or(&[][..], Vec::as_slice);
        if model.is_empty() || own.state != State::Here || on.iter().any(|p| p == provider) {
            return None;
        }
        if !on.is_empty() {
            return Some(OTHER_MODEL_PROVIDER.into());
        }
        let missing = self.missing().join(", ");
        (!missing.is_empty()).then(|| {
            format!("This conversation is on {provider}, which does not list this model, and Codex has not got the model list of {missing} yet. If the model is from there, start a new session once it shows in the list.")
        })
    }

    fn join(&mut self) {
        let lists = self.lists.iter();
        let lists: Vec<_> = lists
            .map(|l| (l.provider.as_str(), &l.models[..]))
            .collect();
        (self.models, self.providers) = join_providers(&lists);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn models(ids: &[&str]) -> Vec<ModelOption> {
        let model = |id: &&str| ModelOption {
            id: (*id).into(),
            label: (*id).into(),
            description: String::new(),
            effort_levels: vec![Effort::Low],
        };
        ids.iter().map(model).collect()
    }

    fn config(default: &str, others: &[&str]) -> Option<ModelProviders> {
        Some(ModelProviders {
            default: default.into(),
            others: others.iter().map(|&o| o.into()).collect(),
            one_catalog: false,
        })
    }

    /// A preflight's catalog; the default provider lists `ids`.
    fn checked(default: &str, others: &[&str], ids: &[&str]) -> Catalog {
        let mut cat = Catalog::default();
        cat.checked(config(default, others), models(ids), None);
        cat
    }

    fn ids(cat: &Catalog) -> Vec<String> {
        cat.models().into_iter().map(|m| m.id).collect()
    }

    #[test]
    fn lists_join_in_the_configs_order_whichever_comes_first() {
        let mut cat = checked("openai", &["a", "b"], &["gpt"]);
        assert_eq!(ids(&cat), ["gpt"]);
        assert_eq!(cat.missing(), ["a", "b"]);
        assert!(cat.arrived("b", models(&["both", "b1"]), None));
        assert_eq!(cat.route("both", false).provider.as_deref(), Some("b"));
        assert!(cat.arrived("a", models(&["both"]), None));
        assert_eq!(ids(&cat), ["gpt", "both", "b1"]);
        assert_eq!(cat.route("both", false).provider.as_deref(), Some("a"));
        assert!(!cat.is_missing_lists());
        // One that left the config meanwhile is not taken.
        assert!(!cat.arrived("gone", models(&["x"]), None));
    }

    #[test]
    fn an_empty_list_is_one_still_to_come() {
        let mut cat = checked("gateway", &["openai"], &[]);
        assert_eq!(cat.missing(), ["gateway", "openai"]);
        assert_eq!(ids(&cat), [FALLBACK_MODEL_ID]);
        assert!(!cat.arrived("gateway", Vec::new(), None));
        assert!(cat.failed("gateway"), "news the first time");
        assert!(!cat.failed("gateway"));
        assert!(cat.arrived("gateway", models(&["glm", "kimi"]), Some("kimi".into())));
        assert_eq!(cat.default_model(), "kimi");
        assert!(!cat.failed("gateway"), "a late answer changes nothing");
        assert!(!cat.arrived("gateway", models(&["old"]), None));
        assert_eq!(ids(&cat), ["glm", "kimi"]);
        assert_eq!(cat.missing(), ["openai"]);
        cat.leave_out("openai");
        assert!(!cat.is_missing_lists());
    }

    #[test]
    fn another_preflight_keeps_what_was_listed_until_the_new_lists_come() {
        let mut cat = checked("openai", &["a", "b"], &["gpt"]);
        cat.arrived("a", models(&["a1"]), None);
        cat.arrived("b", models(&["b1"]), None);
        // The default provider's list failed, and `b` left the config.
        cat.checked(config("openai", &["a"]), Vec::new(), None);
        assert_eq!(ids(&cat), ["gpt", "a1"]);
        assert_eq!(cat.missing(), ["openai", "a"]);
        assert!(cat.is_settled("a1", false));
        assert!(cat.failed("a"), "news again");
        cat.arrived("a", models(&["a2"]), None);
        assert_eq!(ids(&cat), ["gpt", "a2"]);
    }

    #[test]
    fn a_config_that_cannot_be_read_is_the_last_one() {
        let mut cat = checked("gateway", &["openai"], &["glm"]);
        cat.arrived("openai", models(&["gpt"]), None);
        cat.checked(None, models(&["glm", "kimi"]), None);
        assert_eq!(ids(&cat), ["glm", "kimi", "gpt"]);
        assert_eq!(cat.missing(), ["openai"]);
        // With none before, everything is OpenAI's, as in a config that names no provider.
        let mut cat = Catalog::default();
        cat.checked(None, models(&["gpt"]), None);
        assert!(cat.is_default("openai") && !cat.is_missing_lists());
    }

    #[test]
    fn a_process_waits_only_for_a_list_that_may_have_its_model() {
        let mut cat = checked("gateway", &["openai", "vpn"], &["glm"]);
        assert!(cat.is_settled("glm", false));
        assert!(cat.is_settled("", true), "the config's own model");
        assert!(!cat.is_settled("gpt", true));
        cat.failed("vpn");
        cat.arrived("openai", models(&["gpt"]), None);
        assert!(cat.is_settled("gpt", false));
        // In no list: it waits while there is nothing to do, since `vpn` is asked again.
        assert!(!cat.is_settled("other", false));
        assert!(cat.is_settled("other", true));
        cat.arrived("vpn", models(&["v1"]), None);
        assert!(cat.is_settled("other", false));
        assert!(Catalog::default().is_settled("gpt", false), "no preflight");
    }

    #[test]
    fn only_a_new_thread_names_its_model_provider() {
        let mut cat = checked("gateway", &["openai"], &["glm", "both"]);
        // Every model is the default provider's so far.
        assert_eq!(cat.route("glm", false).provider, None);
        cat.arrived("openai", models(&["both", "gpt"]), None);
        for (model, provider) in [("glm", "gateway"), ("both", "gateway"), ("gpt", "openai")] {
            let route = cat.route(model, false);
            assert_eq!(route.provider.as_deref(), Some(provider), "{model}");
            assert_eq!(route.efforts, Some(vec![Effort::Low]));
            assert_eq!(cat.route(model, true).provider, None, "{model}");
        }
        assert_eq!(cat.route("other", false), ModelRoute::default());
    }

    #[test]
    fn a_thread_that_fails_with_a_model_its_provider_does_not_list_gets_advice() {
        let mut cat = checked("gateway", &["openai", "vpn"], &["glm", "both"]);
        cat.arrived("openai", models(&["both", "gpt"]), None);
        let other = Some(OTHER_MODEL_PROVIDER.to_string());
        assert_eq!(cat.advice("gpt", "gateway"), other);
        assert_eq!(cat.advice("glm", "openai"), other);
        for (model, provider) in [("both", "gateway"), ("both", "openai"), ("", "gateway")] {
            assert_eq!(cat.advice(model, provider), None, "{model} on {provider}");
        }
        // `vpn` has not said what it lists, so it may be the one that has the model.
        assert_eq!(cat.advice("gpt", "vpn"), None);
        let unknown = cat.advice("in no list", "gateway").unwrap();
        assert!(unknown.contains("on gateway") && unknown.contains("list of vpn"));
        cat.arrived("vpn", models(&["v1"]), None);
        assert_eq!(cat.advice("gpt", "vpn"), other);
        assert_eq!(cat.advice("in no list", "gateway"), None);
        assert_eq!(cat.advice("gpt", "not in the config"), None);
    }

    #[test]
    fn openais_models_bring_codexs_own_catalog() {
        let mut cat = checked("gateway", &["openai"], &["glm", "both"]);
        cat.arrived("openai", models(&["both", "gpt"]), None);
        assert_eq!(cat.route("gpt", false).catalog, None);
        let own = Some(Arc::new(OwnCatalog::new("{}".into())));
        cat.set_openai_catalog(own.clone());
        for resuming in [false, true] {
            assert_eq!(cat.route("gpt", resuming).catalog, own);
            assert_eq!(cat.route("glm", resuming).catalog, None);
            // New sessions get it from the gateway, and a started one may be on either.
            assert_eq!(cat.route("both", resuming).catalog, None);
        }
        cat.checked(
            config("gateway", &["openai", "vpn"]),
            models(&["glm"]),
            None,
        );
        cat.arrived("vpn", models(&["gpt"]), None);
        assert_eq!(cat.route("gpt", false).catalog, own, "OpenAI comes first");
        assert_eq!(cat.route("gpt", true).catalog, None, "it may be on `vpn`");
    }
}
