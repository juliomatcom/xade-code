use tokio::sync::mpsc;

use crate::error::ProviderError;
use crate::events::{ProviderEvent, SessionCommand};
use crate::ids::ProviderId;
use crate::model::{Effort, ImportedSession, ModelOption, QuotaGroup, RunningSession, SpawnConfig};
use crate::token_rate::TokenCounting;

/// Not `Clone`: it owns the single receiver of the session's events.
#[derive(Debug)]
pub struct SessionHandle {
    pub commands: mpsc::UnboundedSender<SessionCommand>,
    pub events: mpsc::UnboundedReceiver<ProviderEvent>,
    /// Whether this spawn put `SpawnConfig::instructions` into the provider's instruction
    /// channel. A failed write or merge reports false; the actor then sends the text in the
    /// prompt instead.
    pub instructions_delivered: bool,
}

pub trait AgentProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn display_name(&self) -> &'static str;
    fn models(&self) -> Vec<ModelOption>;
    fn default_model(&self) -> String;
    fn effort_levels(&self) -> Vec<Effort>;
    /// Blocking is fine; called at startup, after a CLI update and when the user asks again.
    fn preflight(&self) -> Result<(), ProviderError>;
    /// Whether some of the models are still to come: `preflight` does not wait for the ones a slow
    /// or failing source would hold up.
    fn models_missing(&self) -> bool {
        false
    }
    /// Asks once for the models still to come; `models` has them as they arrive. Blocking; callers
    /// use `spawn_blocking`, and call again later while `models_missing`.
    fn load_missing_models(&self) {}
    /// Whether a saved `model_id` can be used: it is listed, or could be in a list still to come.
    fn offers(&self, model_id: &str) -> bool {
        // Before the models: a list that comes in between is then among them.
        if self.models_missing() {
            return true;
        }
        let models = self.models();
        models.is_empty() || models.iter().any(|m| m.id == model_id)
    }
    /// Account shown in the status bar, set by the last `preflight`; `None` when unknown or
    /// logged out. For on-screen display only: never log, persist or put it in a report.
    fn account_label(&self) -> Option<String> {
        None
    }
    /// Installed CLI version shown in the Status modal, set by the last `preflight`; `None` when
    /// not installed or unknown.
    fn cli_version(&self) -> Option<String> {
        None
    }
    /// Whether a process is built for one Auto mode: the session then respawns it, once idle,
    /// after a change. `SessionCommand::SetAutoMode` is sent either way.
    fn respawn_on_auto_change(&self) -> bool {
        false
    }
    /// Whether `update_cli` can update the vendor CLI.
    fn supports_cli_update(&self) -> bool {
        false
    }
    /// Updates the vendor CLI (its install script or its own update command, see
    /// `proc::update_cli`) and waits for it. Blocking (up to five minutes); callers use
    /// `spawn_blocking`.
    fn update_cli(&self) -> Result<(), ProviderError> {
        Err(ProviderError::Spawn("not supported".into()))
    }
    /// Whether `spawn` delivers `SpawnConfig::instructions` through the provider's own
    /// instructions channel (system prompt, developer instructions or instruction files).
    fn supports_instructions(&self) -> bool {
        false
    }
    /// Whether instructions added on a resumed process are applied by the CLI (OpenCode and
    /// Antigravity do; Claude and Codex ignore text added to an existing conversation).
    fn instructions_apply_on_resume(&self) -> bool {
        false
    }
    /// Whether `spawn` gives the CLI `SpawnConfig::computer_use`.
    fn supports_computer_use(&self) -> bool {
        false
    }
    /// Whether `spawn` gives the CLI `SpawnConfig::tools` (the read-only `xade_tools` server).
    fn supports_tools(&self) -> bool {
        false
    }
    /// Whether a process that has the `computer` tool is built for one Auto mode.
    fn computer_use_follows_auto(&self) -> bool {
        false
    }
    /// How streamed output pieces map to tokens for the live rate meter; `None` disables it.
    fn token_counting(&self, _model_id: &str) -> Option<TokenCounting> {
        None
    }
    /// Must be called inside a tokio runtime: starts a task and returns its channels.
    fn spawn(&self, cfg: SpawnConfig) -> Result<SessionHandle, ProviderError>;
    /// Sessions found in the provider's own history. Blocking; callers use `spawn_blocking`.
    fn import_sessions(&self) -> Vec<ImportedSession> {
        Vec::new()
    }
    /// A session `import_sessions` returned was not stored (it was open in Xade Code): the next
    /// import must return it again even if its transcript did not change since.
    fn forget_imported(&self, _provider_session_id: &str) {}
    /// Sessions running right now in live processes. Blocking; callers use `spawn_blocking`.
    fn running_sessions(&self) -> Vec<RunningSession> {
        Vec::new()
    }
    /// The provider's quota right now, asked of it on demand. Providers that report quota in their
    /// event stream (Claude) keep the empty default. Blocking; callers use `spawn_blocking`.
    fn quota(&self) -> Result<Vec<QuotaGroup>, ProviderError> {
        Ok(Vec::new())
    }
    /// Removes the provider's own copy of a session (its transcript). Already gone is Ok.
    /// Blocking; callers use `spawn_blocking`.
    fn delete_session(&self, _provider_session_id: &str) -> Result<(), ProviderError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// Its last list comes right after the first question.
    #[derive(Default)]
    struct Arriving(AtomicBool);

    impl Arriving {
        fn is_here(&self) -> bool {
            self.0.swap(true, Ordering::Relaxed)
        }
    }

    impl AgentProvider for Arriving {
        fn id(&self) -> ProviderId {
            ProviderId::Codex
        }
        fn display_name(&self) -> &'static str {
            "Codex"
        }
        fn models(&self) -> Vec<ModelOption> {
            let ids: &[&str] = match self.is_here() {
                true => &["first", "late"],
                false => &["first"],
            };
            let model = |id: &&str| ModelOption {
                id: (*id).into(),
                label: (*id).into(),
                description: String::new(),
                effort_levels: Vec::new(),
            };
            ids.iter().map(model).collect()
        }
        fn models_missing(&self) -> bool {
            !self.is_here()
        }
        fn default_model(&self) -> String {
            "first".into()
        }
        fn effort_levels(&self) -> Vec<Effort> {
            Vec::new()
        }
        fn preflight(&self) -> Result<(), ProviderError> {
            Ok(())
        }
        fn spawn(&self, _cfg: SpawnConfig) -> Result<SessionHandle, ProviderError> {
            Err(ProviderError::NotInstalled)
        }
    }

    #[test]
    fn a_model_is_offered_before_and_after_its_list_comes() {
        let provider = Arriving::default();
        assert!(provider.offers("late"), "it comes while this is asked");
        assert!(provider.offers("late"));
        assert!(!provider.offers("in no list"));
    }
}
