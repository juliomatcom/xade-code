//! The models Codex offers: one list for each model provider in the user's config. The default
//! provider's comes with the preflight and the others after it, so a gateway that does not answer
//! never holds Codex back.

use std::collections::HashMap;
use std::path::PathBuf;

use xade_core::{Effort, ModelOption};

use crate::models::{
    fallback_models, join_providers, ModelProviders, FALLBACK_MODEL_ID, OPENAI_PROVIDER,
};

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
    /// The default model provider's first, then the others in the config's order.
    lists: Vec<List>,
    /// All the lists as one.
    models: Vec<ModelOption>,
    /// The model providers that list each id; the first one gets its new sessions.
    providers: HashMap<String, Vec<String>>,
    /// The config replaces every provider's list with one, OpenAI's too.
    one_catalog: bool,
    /// Codex's own catalog, which OpenAI's models need then.
    openai_catalog: Option<PathBuf>,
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
    pub catalog: Option<PathBuf>,
    /// The model providers that do not list a model others do: a thread that started on one of
    /// them stays there.
    pub not_on: Vec<String>,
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

    /// Takes what a preflight read: the config's model providers and the default one's list. The
    /// other providers keep the models they had until their new lists come.
    pub fn checked(
        &mut self,
        config: ModelProviders,
        models: Vec<ModelOption>,
        default_model: Option<String>,
    ) {
        let mut before = std::mem::take(&mut self.lists);
        let list = |provider: String| {
            let old = before.iter().position(|l| l.provider == provider);
            let old = old.map(|i| before.swap_remove(i));
            let (models, default_model) =
                old.map_or_else(Default::default, |l| (l.models, l.default_model));
            List {
                provider,
                state: State::Waiting,
                models,
                default_model,
            }
        };
        let default = config.default.clone();
        let all = std::iter::once(config.default).chain(config.others);
        self.lists = all.map(list).collect();
        self.one_catalog = config.one_catalog;
        self.join();
        self.arrived(&default, models, default_model);
    }

    /// Takes `provider`'s list; whether it was one. Codex answers with an empty list for a gateway
    /// that fails or does not answer, so that is still to come.
    pub fn arrived(
        &mut self,
        provider: &str,
        models: Vec<ModelOption>,
        default_model: Option<String>,
    ) -> bool {
        let list = self.lists.iter_mut().find(|l| l.provider == provider);
        let Some(list) = list.filter(|_| !models.is_empty()) else {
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
    pub fn set_openai_catalog(&mut self, file: Option<PathBuf>) {
        self.openai_catalog = file;
    }

    pub fn one_catalog(&self) -> bool {
        self.one_catalog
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
        let here = self.lists.iter().filter(|l| l.state == State::Here);
        ModelRoute {
            efforts: self
                .models
                .iter()
                .find(|m| m.id == model)
                .map(|m| m.effort_levels.clone()),
            provider: on.first().filter(|_| named && !resuming).cloned(),
            catalog: self.openai_catalog.clone().filter(|_| openai),
            not_on: here
                .map(|l| l.provider.clone())
                .filter(|p| !on.is_empty() && !on.contains(p))
                .collect(),
        }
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

    fn config(default: &str, others: &[&str]) -> ModelProviders {
        ModelProviders {
            default: default.into(),
            others: others.iter().map(|&o| o.into()).collect(),
            one_catalog: false,
        }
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
    fn a_thread_cannot_use_a_model_its_own_provider_does_not_list_when_another_does() {
        let mut cat = checked("gateway", &["openai", "vpn"], &["glm", "both"]);
        cat.arrived("openai", models(&["both", "gpt"]), None);
        assert_eq!(cat.route("gpt", true).not_on, ["gateway"]);
        assert_eq!(cat.route("glm", true).not_on, ["openai"]);
        // `vpn` has not said what it lists.
        assert!(cat.route("both", true).not_on.is_empty());
        assert!(cat.route("in no list", true).not_on.is_empty());
    }

    #[test]
    fn openais_models_bring_codexs_own_catalog() {
        let mut cat = checked("gateway", &["openai"], &["glm", "both"]);
        cat.arrived("openai", models(&["both", "gpt"]), None);
        assert_eq!(cat.route("gpt", false).catalog, None);
        let file = Some(PathBuf::from("/tmp/models.json"));
        cat.set_openai_catalog(file.clone());
        for resuming in [false, true] {
            assert_eq!(cat.route("gpt", resuming).catalog, file);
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
        assert_eq!(cat.route("gpt", false).catalog, file, "OpenAI comes first");
        assert_eq!(cat.route("gpt", true).catalog, None, "it may be on `vpn`");
    }
}
