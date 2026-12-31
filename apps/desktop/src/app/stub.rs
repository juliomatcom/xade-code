//! A scripted provider for the app's unit tests.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::*;

pub(crate) struct StubProvider {
    id: ProviderId,
    name: &'static str,
    models: Mutex<Vec<xade_core::ModelOption>>,
    /// What each `load_missing_models` brings; none is a failed one.
    late: Mutex<VecDeque<Vec<xade_core::ModelOption>>>,
    /// How long `preflight` takes and what it returns.
    preflight: (Duration, Result<(), ProviderError>),
    version: Option<String>,
    /// What `update_cli` returns and how often it ran; `None` has no update command.
    update: Option<(Result<(), ProviderError>, Arc<AtomicUsize>)>,
}

impl StubProvider {
    /// A preflight that takes `delay` and returns `result`.
    pub(crate) fn preflighting(
        mut self,
        delay: Duration,
        result: Result<(), ProviderError>,
    ) -> Self {
        self.preflight = (delay, result);
        self
    }

    pub(crate) fn with_models(mut self, models: Vec<xade_core::ModelOption>) -> Self {
        self.models = Mutex::new(models);
        self
    }

    /// Models the preflight leaves for later: what each ask for them brings, none for a failed one.
    pub(crate) fn with_late_models(mut self, asks: &[&[&str]]) -> Self {
        self.late = Mutex::new(asks.iter().map(|ids| options(ids)).collect());
        self
    }

    pub(crate) fn with_version(mut self, version: &str) -> Self {
        self.version = Some(version.into());
        self
    }

    /// A CLI with an update command that returns `result` and counts its runs in `runs`.
    pub(crate) fn with_cli_update(
        mut self,
        result: Result<(), ProviderError>,
        runs: Arc<AtomicUsize>,
    ) -> Self {
        self.update = Some((result, runs));
        self
    }

    pub(crate) fn claude() -> Self {
        Self::new(ProviderId::Claude, "Claude", &["opus"])
    }

    pub(crate) fn antigravity() -> Self {
        Self::new(ProviderId::Antigravity, "Antigravity", &["gemini-4-neon"])
    }

    pub(crate) fn codex() -> Self {
        Self::new(ProviderId::Codex, "Codex", &["gpt-6-luna"])
    }

    pub(crate) fn opencode() -> Self {
        Self::new(
            ProviderId::OpenCode,
            "OpenCode",
            &["opencode-go/glm-5.3-flash"],
        )
    }

    pub(crate) fn grok() -> Self {
        Self::new(ProviderId::Grok, "Grok", &["grok-4.7"])
    }

    pub(crate) fn copilot() -> Self {
        Self::new(ProviderId::Copilot, "Copilot", &["auto"])
    }

    fn new(id: ProviderId, name: &'static str, models: &[&str]) -> Self {
        Self {
            id,
            name,
            models: Mutex::new(options(models)),
            late: Mutex::default(),
            preflight: (Duration::ZERO, Ok(())),
            version: None,
            update: None,
        }
    }
}

fn options(ids: &[&str]) -> Vec<xade_core::ModelOption> {
    let option = |id: &&str| xade_core::ModelOption {
        id: (*id).into(),
        label: (*id).into(),
        description: String::new(),
        effort_levels: vec![xade_core::Effort::Low, xade_core::Effort::High],
    };
    ids.iter().map(option).collect()
}

impl AgentProvider for StubProvider {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn display_name(&self) -> &'static str {
        self.name
    }
    fn models(&self) -> Vec<xade_core::ModelOption> {
        self.models.lock().unwrap().clone()
    }
    fn models_missing(&self) -> bool {
        !self.late.lock().unwrap().is_empty()
    }
    fn load_missing_models(&self) {
        let mut late = self.late.lock().unwrap();
        if let Some(came) = late.pop_front() {
            self.models.lock().unwrap().extend(came);
        }
    }
    fn default_model(&self) -> String {
        self.models.lock().unwrap()[0].id.clone()
    }
    fn effort_levels(&self) -> Vec<xade_core::Effort> {
        vec![xade_core::Effort::Low, xade_core::Effort::High]
    }
    fn cli_version(&self) -> Option<String> {
        self.version.clone()
    }
    fn supports_cli_update(&self) -> bool {
        self.update.is_some()
    }
    fn update_cli(&self) -> Result<(), ProviderError> {
        let (result, runs) = self.update.as_ref().ok_or(ProviderError::NotInstalled)?;
        runs.fetch_add(1, Ordering::SeqCst);
        result.clone()
    }
    fn preflight(&self) -> Result<(), ProviderError> {
        std::thread::sleep(self.preflight.0);
        self.preflight.1.clone()
    }
    fn spawn(
        &self,
        _cfg: xade_core::SpawnConfig,
    ) -> Result<xade_core::SessionHandle, ProviderError> {
        Err(ProviderError::NotInstalled)
    }
}
