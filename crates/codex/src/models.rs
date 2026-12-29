//! Parsing for Codex `model/list`, `config/read` (model providers) and `account/read` responses.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use xade_core::{Effort, ModelOption};

pub const FALLBACK_MODEL_ID: &str = "gpt-6-luna";

/// Codex's own model provider, used when the config names none.
pub const OPENAI_PROVIDER: &str = "openai";

const LEVELS: [(&str, Effort); 5] = [
    ("low", Effort::Low),
    ("medium", Effort::Medium),
    ("high", Effort::High),
    ("xhigh", Effort::XHigh),
    ("max", Effort::Max),
];

fn parse_effort(s: &str) -> Option<Effort> {
    LEVELS.iter().find(|(k, _)| *k == s).map(|(_, e)| *e)
}

fn rank(e: Effort) -> usize {
    LEVELS
        .iter()
        .position(|(_, l)| *l == e)
        .unwrap_or(LEVELS.len())
}

/// Static fallback catalog used if preflight has not populated models.
pub fn fallback_models() -> Vec<ModelOption> {
    vec![ModelOption {
        id: FALLBACK_MODEL_ID.to_string(),
        label: "GPT-6-Luna".to_string(),
        description: String::new(),
        effort_levels: vec![
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::XHigh,
            Effort::Max,
        ],
    }]
}

/// Parses a `model/list` result into `(models, default_model_id)`.
/// Hidden models and unknown/unsupported effort levels (e.g. `ultra`) are skipped.
pub fn parse_models(result: &Value) -> (Vec<ModelOption>, Option<String>) {
    let items = result
        .get("data")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut default_id = None;
    for entry in items {
        if entry
            .get("hidden")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let label = entry
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut effort_levels = Vec::new();
        if let Some(efforts) = entry
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
        {
            for e in efforts {
                let Some(raw) = e.get("reasoningEffort").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(level) = parse_effort(raw) {
                    if !effort_levels.contains(&level) {
                        effort_levels.push(level);
                    }
                }
            }
        }
        effort_levels.sort_by_key(|e| rank(*e));
        if default_id.is_none()
            && entry
                .get("isDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            default_id = Some(id.to_string());
        }
        out.push(ModelOption {
            id: id.to_string(),
            label: label.to_string(),
            description: description.to_string(),
            effort_levels,
        });
    }
    if default_id.is_none() {
        default_id = out.first().map(|m| m.id.clone());
    }
    (out, default_id)
}

/// The model providers in the user's Codex config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelProviders {
    /// The one Codex uses when none is named.
    pub default: String,
    pub others: Vec<String>,
    /// The config has a `model_catalog_json`, which replaces every provider's list, OpenAI's too.
    pub one_catalog: bool,
}

/// Reads a `config/read` result. Only the ids are taken, since the frame can carry the user's keys
/// and headers.
pub fn parse_model_providers(result: &Value) -> ModelProviders {
    let config = &result["config"];
    let default = config["model_provider"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(OPENAI_PROVIDER);
    let mut others = Vec::new();
    let configured = config["model_providers"].as_object();
    for id in std::iter::once(OPENAI_PROVIDER).chain(
        configured
            .into_iter()
            .flat_map(|m| m.keys().map(String::as_str)),
    ) {
        if id != default && !others.iter().any(|o| o == id) {
            others.push(id.to_string());
        }
    }
    ModelProviders {
        default: default.to_string(),
        others,
        one_catalog: config["model_catalog_json"].is_string(),
    }
}

/// Joins the models of several model providers, given with the default provider's first, and says
/// which provider each belongs to. An id listed twice belongs to the first; a model named like one
/// of OpenAI's shows its id, so the two can be told apart. The map is empty when every model is the
/// default provider's: nothing needs naming then.
pub fn join_providers(
    lists: Vec<(String, Vec<ModelOption>)>,
) -> (Vec<ModelOption>, HashMap<String, String>) {
    let name = |m: &ModelOption| m.label.to_lowercase().replace(' ', "-");
    let default = lists.first().map(|(id, _)| id.clone());
    let openai: HashSet<String> = lists
        .iter()
        .filter(|(id, _)| id == OPENAI_PROVIDER)
        .flat_map(|(_, models)| models.iter().map(name))
        .collect();
    let mut out = Vec::new();
    let mut providers = HashMap::new();
    for (provider, models) in lists {
        for mut model in models {
            if providers.contains_key(&model.id) {
                continue;
            }
            if provider != OPENAI_PROVIDER && openai.contains(&name(&model)) {
                model.label.clone_from(&model.id);
            }
            providers.insert(model.id.clone(), provider.clone());
            out.push(model);
        }
    }
    if providers.values().all(|p| Some(p) == default.as_ref()) {
        providers.clear();
    }
    (out, providers)
}

/// Auth state reported by `account/read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountStatus {
    /// Signed in; optional display-only label (email for ChatGPT auth, `"API key"` for API key).
    LoggedIn(Option<String>),
    NotLoggedIn,
}

/// Parses an `account/read` result. Never logs the email.
pub fn parse_account(result: &Value) -> AccountStatus {
    match result.get("account") {
        Some(Value::Object(map)) => {
            let label = match map.get("type").and_then(Value::as_str) {
                Some("chatgpt") => map
                    .get("email")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from),
                Some("apiKey") => Some("API key".to_string()),
                _ => None,
            };
            AccountStatus::LoggedIn(label)
        }
        _ => {
            let requires = result
                .get("requiresOpenaiAuth")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if requires {
                AccountStatus::NotLoggedIn
            } else {
                AccountStatus::LoggedIn(None)
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn model(id: &str, label: &str) -> ModelOption {
        ModelOption {
            id: id.into(),
            label: label.into(),
            description: String::new(),
            effort_levels: Vec::new(),
        }
    }

    #[test]
    fn the_default_provider_is_openai_unless_the_config_names_one() {
        let of = |config: Value| parse_model_providers(&json!({ "config": config }));
        let providers = |default: &str, others: &[&str]| ModelProviders {
            default: default.into(),
            others: others.iter().map(|&o| o.into()).collect(),
            one_catalog: false,
        };
        let none = providers("openai", &[]);
        assert_eq!(of(json!({"model_provider": null})), none);
        assert_eq!(parse_model_providers(&json!({})), none);
        let configured = json!({"gateway": {"name": "G"}, "openai": {}});
        assert_eq!(
            of(json!({"model_providers": configured})),
            providers("openai", &["gateway"])
        );
        assert_eq!(
            of(json!({"model_provider": "gateway", "model_providers": configured})),
            providers("gateway", &["openai"])
        );
        assert!(of(json!({"model_catalog_json": "/m.json"})).one_catalog);
        assert!(!of(json!({"model_catalog_json": null})).one_catalog);
    }

    #[test]
    fn joined_models_know_their_provider_and_tell_same_names_apart() {
        let openai = vec![
            model("gpt-6-astra", "GPT-6-Astra"),
            model("shared", "Shared"),
        ];
        let gateway = vec![
            model("zai/glm-5.3", "GLM 5.3"),
            model("openai/gpt-6-astra", "GPT-6 Astra"),
            model("shared", "Shared"),
        ];
        for openai_first in [true, false] {
            let mut lists = vec![
                ("openai".to_string(), openai.clone()),
                ("gateway".to_string(), gateway.clone()),
            ];
            if !openai_first {
                lists.reverse();
            }
            let (models, providers) = join_providers(lists);
            let label = |id: &str| {
                let found = models.iter().find(|m| m.id == id).expect("model");
                found.label.clone()
            };
            assert_eq!(models.len(), 4);
            assert_eq!(label("gpt-6-astra"), "GPT-6-Astra");
            assert_eq!(label("openai/gpt-6-astra"), "openai/gpt-6-astra");
            assert_eq!(label("zai/glm-5.3"), "GLM 5.3");
            assert_eq!(providers["gpt-6-astra"], "openai");
            assert_eq!(providers["zai/glm-5.3"], "gateway");
            let first = if openai_first { "openai" } else { "gateway" };
            assert_eq!(providers["shared"], first);
        }
    }

    #[test]
    fn a_single_provider_needs_no_naming() {
        let list = vec![model("a", "A")];
        let (models, providers) = join_providers(vec![
            ("openai".into(), list.clone()),
            ("gateway".into(), list.clone()),
        ]);
        assert_eq!(models, list);
        assert!(providers.is_empty());
        // The default provider listed nothing: the other's models still name it.
        let (_, providers) =
            join_providers(vec![("gateway".into(), vec![]), ("openai".into(), list)]);
        assert_eq!(providers["a"], "openai");
    }

    #[test]
    fn parses_models_skips_hidden_and_drops_ultra_effort() {
        let res = json!({
            "data": [
                {
                    "id": "gpt-6.2-sol",
                    "displayName": "GPT-6.2-Sol",
                    "description": "Fast model.",
                    "hidden": false,
                    "isDefault": true,
                    "supportedReasoningEfforts": [
                        {"reasoningEffort": "ultra"},
                        {"reasoningEffort": "high"},
                        {"reasoningEffort": "low"},
                        {"reasoningEffort": "max"},
                        {"reasoningEffort": "high"}
                    ]
                },
                {
                    "id": "secret-hidden",
                    "displayName": "Hidden",
                    "hidden": true,
                    "isDefault": false,
                    "supportedReasoningEfforts": []
                },
                {
                    "id": "gpt-5.5",
                    "displayName": "GPT-5.5",
                    "description": "Legacy.",
                    "hidden": false,
                    "isDefault": false,
                    "supportedReasoningEfforts": [
                        {"reasoningEffort": "low"},
                        {"reasoningEffort": "medium"},
                        {"reasoningEffort": "high"},
                        {"reasoningEffort": "xhigh"}
                    ]
                }
            ]
        });
        let (models, default_id) = parse_models(&res);
        assert_eq!(default_id.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gpt-6.2-sol");
        assert_eq!(models[0].label, "GPT-6.2-Sol");
        assert_eq!(models[0].description, "Fast model.");
        assert_eq!(
            models[0].effort_levels,
            [Effort::Low, Effort::High, Effort::Max]
        );
        assert_eq!(models[1].id, "gpt-5.5");
        assert_eq!(
            models[1].effort_levels,
            [Effort::Low, Effort::Medium, Effort::High, Effort::XHigh]
        );
    }

    #[test]
    fn default_falls_back_to_first_model_when_none_marked_default() {
        let res = json!({"data": [{"id": "m1", "hidden": false, "isDefault": false}]});
        let (models, default_id) = parse_models(&res);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].label, "m1");
        assert_eq!(default_id.as_deref(), Some("m1"));
    }

    #[test]
    fn parses_account_variants() {
        assert_eq!(
            parse_account(&json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": true})),
            AccountStatus::LoggedIn(Some("API key".into()))
        );
        assert_eq!(
            parse_account(&json!({
                "account": {"type": "chatgpt", "email": "u@example.com", "planType": "plus"},
                "requiresOpenaiAuth": true
            })),
            AccountStatus::LoggedIn(Some("u@example.com".into()))
        );
        assert_eq!(
            parse_account(&json!({"account": null, "requiresOpenaiAuth": true})),
            AccountStatus::NotLoggedIn
        );
        assert_eq!(
            parse_account(&json!({"account": null, "requiresOpenaiAuth": false})),
            AccountStatus::LoggedIn(None)
        );
    }
}
