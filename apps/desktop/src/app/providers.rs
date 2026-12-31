//! Provider availability, preflight, quota and the first-run guide.

use super::*;

/// The wait before asking again for the models that did not come; it triples up to
/// `LISTS_RETRY_MAX`.
const LISTS_RETRY: Duration = Duration::from_secs(5);
const LISTS_RETRY_MAX: Duration = Duration::from_secs(300);

/// The background asks for the models a preflight left for later, by provider.
#[derive(Default)]
pub struct ModelLists {
    asks: HashMap<ProviderId, ListsAsk>,
    /// Goes up when an ask ends: a provider may have more models than before.
    pub revision: u64,
}

#[derive(Default)]
struct ListsAsk {
    running: bool,
    /// Asks ended since the last preflight.
    ended: u32,
    /// When to ask again; `None` is at once.
    next: Option<Instant>,
}

impl ModelLists {
    /// Whether to ask `id` now, which then counts as asked.
    pub(super) fn start(&mut self, id: ProviderId, now: Instant) -> bool {
        let ask = self.asks.entry(id).or_default();
        let start = !ask.running && ask.next.is_none_or(|t| now >= t);
        ask.running |= start;
        start
    }

    /// An ask ended. None is the last one while models are missing: a gateway may be back long
    /// after.
    pub(super) fn ended(&mut self, id: ProviderId, now: Instant) {
        let ask = self.asks.entry(id).or_default();
        let wait = LISTS_RETRY.saturating_mul(3u32.saturating_pow(ask.ended));
        ask.next = Some(now + wait.min(LISTS_RETRY_MAX));
        ask.ended += 1;
        ask.running = false;
        self.revision += 1;
    }

    /// A new preflight leaves its own lists for later: they are asked for at once.
    pub(super) fn preflighted(&mut self, id: ProviderId) {
        if let Some(ask) = self.asks.get_mut(&id) {
            (ask.ended, ask.next) = (0, None);
        }
    }
}

impl App {
    pub(super) fn load_saved_quota(&self) {
        let (reader, bridge) = (self.reader.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            match reader.load_quota().await {
                Ok(q) => bridge.send(UiMsg::SavedQuota(q)),
                Err(e) => read_failed(&bridge, crate::i18n::t().app.err_read_usage, &e),
            }
        });
    }

    /// Asks each available provider for its quota every `QUOTA_POLL` and after its turns; one ask
    /// per provider in flight. Providers that report quota in events answer with nothing.
    pub(super) fn poll_provider_quota(&mut self) {
        for p in self.providers.clone() {
            let id = p.id();
            let due = self
                .quota_checked
                .get(&id)
                .is_none_or(|t| t.elapsed() >= QUOTA_POLL);
            if !due || self.quota_inflight.contains(&id) || !self.available(id) {
                continue;
            }
            self.quota_checked.insert(id, Instant::now());
            self.quota_inflight.insert(id);
            let bridge = self.bridge.clone();
            self.rt
                .spawn_blocking(move || bridge.send(UiMsg::ProviderQuota(id, p.quota())));
        }
    }

    /// Asks each available provider for the models its preflight left for later, and again, less
    /// and less often, while some do not come; one ask per provider in flight.
    pub(super) fn poll_model_lists(&mut self) {
        let now = Instant::now();
        for p in &self.providers {
            let id = p.id();
            if !self.available(id) || !p.models_missing() || !self.model_lists.start(id, now) {
                continue;
            }
            let (p, bridge) = (p.clone(), self.bridge.clone());
            self.rt.spawn_blocking(move || {
                p.load_missing_models();
                bridge.send(UiMsg::ModelLists(id));
            });
        }
    }

    pub fn provider_models(&self, id: ProviderId) -> Vec<ModelOption> {
        self.provider(id).map_or_else(Vec::new, |p| p.models())
    }

    /// `AgentProvider::offers` of the provider `id`.
    pub fn offers_model(&self, id: ProviderId, model_id: &str) -> bool {
        self.provider(id).is_some_and(|p| p.offers(model_id))
    }

    pub fn provider_default_model(&self, id: ProviderId) -> String {
        self.provider(id)
            .map_or_else(|| "default".into(), |p| p.default_model())
    }

    pub fn model_effort_levels(&self, id: ProviderId, model_id: &str) -> Vec<Effort> {
        let Some(p) = self.provider(id) else {
            return vec![Effort::Default];
        };
        let mut levels = vec![Effort::Default];
        if let Some(m) = p.models().into_iter().find(|m| m.id == model_id) {
            for e in m.effort_levels {
                if !levels.contains(&e) {
                    levels.push(e);
                }
            }
        } else {
            for e in p.effort_levels() {
                if !levels.contains(&e) {
                    levels.push(e);
                }
            }
        }
        levels
    }

    /// Once per run, when every startup check has reported: opens the guide if none passed, or
    /// (once the first import is done) if the store holds no session at all, as on a new install.
    pub(super) fn offer_guide(&mut self) {
        if self.guide_offered || !self.home.pending.is_empty() {
            return;
        }
        if !self.any_available() {
            self.guide_offered = true;
            self.open_guide();
        } else if self.first_import_done && !self.home.importing {
            self.guide_offered = true;
            self.check_no_sessions();
        }
    }

    /// Sends `UiMsg::NoSessions` when no session exists in any workspace or origin.
    pub(super) fn check_no_sessions(&self) {
        let (writer, reader, bridge) = (
            self.writer.clone(),
            self.reader.clone(),
            self.bridge.clone(),
        );
        self.rt.spawn(async move {
            xade_runtime::flush(&writer).await;
            match reader.list_sessions(None, None, 0, 1).await {
                Ok(page) if page.total == 0 => bridge.send(UiMsg::NoSessions),
                Ok(_) => {}
                Err(e) => read_failed(&bridge, crate::i18n::t().app.err_read_sessions, &e),
            }
        });
    }

    pub fn open_guide(&mut self) {
        self.guide.get_or_insert_with(GuideVm::default);
        self.focus(WindowKind::Guide);
    }

    pub fn close_guide(&mut self) {
        self.guide = None;
        self.drop_window(WindowKind::Guide);
    }

    /// Re-runs every failed preflight, showing those providers as checking until they report.
    pub fn recheck_providers(&mut self) {
        let failed: Vec<_> = self
            .providers
            .iter()
            .map(|p| p.id())
            .filter(|id| !self.available(*id) && !self.home.pending.contains(id))
            .collect();
        for id in failed {
            self.retry_preflight(id);
        }
    }

    /// Re-runs only `id`'s preflight, off the UI thread.
    pub fn retry_preflight(&mut self, id: ProviderId) {
        self.home.pending.insert(id);
        let (provider, bridge) = (self.provider(id).cloned(), self.bridge.clone());
        self.rt.spawn_blocking(move || {
            if let Some(p) = provider {
                bridge.send(UiMsg::Preflight(id, p.preflight()));
            }
        });
    }

    /// Whether `id`'s CLI is installed, checked, and has an update command of its own.
    pub fn can_update_cli(&self, id: ProviderId) -> bool {
        self.provider(id).is_some_and(|p| p.supports_cli_update())
            && !self.home.pending.contains(&id)
            && !matches!(
                self.home.preflight.get(&id),
                Some(Err(ProviderError::NotInstalled))
            )
    }

    /// Runs `id`'s own CLI update off the UI thread, then checks the provider again.
    pub fn update_cli(&mut self, id: ProviderId) {
        if self.home.cli_updating.contains(&id) || !self.can_update_cli(id) {
            return;
        }
        let Some(provider) = self.provider(id).cloned() else {
            return;
        };
        self.home.cli_updating.insert(id);
        self.home.cli_update_errors.remove(&id);
        let bridge = self.bridge.clone();
        self.rt.spawn_blocking(move || {
            let result = provider.update_cli().map_err(|e| match e {
                ProviderError::Spawn(reason) => reason,
                other => other.to_string(),
            });
            bridge.send(UiMsg::CliUpdated(id, result));
        });
    }

    /// Updates every installed CLI that has an update command.
    pub fn update_all_clis(&mut self) {
        let ids: Vec<_> = self.providers.iter().map(|p| p.id()).collect();
        for id in ids {
            self.update_cli(id);
        }
    }

    pub(super) fn provider(&self, id: ProviderId) -> Option<&Arc<dyn AgentProvider>> {
        self.providers.iter().find(|p| p.id() == id)
    }

    /// The provider's name for messages; the id has no name of its own.
    pub fn provider_name(&self, id: ProviderId) -> &'static str {
        self.provider(id)
            .map_or(crate::i18n::t().app.provider_fallback, |p| p.display_name())
    }

    /// Whether `id` passed its preflight (not one still running in the background).
    pub fn available(&self, id: ProviderId) -> bool {
        !self.home.pending.contains(&id)
            && matches!(self.home.preflight.get(&id), None | Some(Ok(())))
    }

    pub fn any_available(&self) -> bool {
        self.providers.iter().any(|p| self.available(p.id()))
    }

    /// Why `id` failed its preflight, or `None` when it did not.
    pub fn preflight_error(&self, id: ProviderId) -> Option<String> {
        self.home
            .preflight
            .get(&id)?
            .as_ref()
            .err()
            .map(|e| e.to_string())
    }

    /// `preflight_error` naming the provider, or `None` when it is available.
    pub fn unavailable_text(&self, id: ProviderId) -> Option<String> {
        let err = self.preflight_error(id)?;
        Some((crate::i18n::t().app.provider_unavailable)(
            self.provider_name(id),
            &err,
        ))
    }

    /// Providers whose CLI is installed and whose preflight is done.
    pub fn visible_providers(&self) -> Vec<ProviderId> {
        self.providers
            .iter()
            .filter(|p| {
                !self.home.pending.contains(&p.id())
                    && !matches!(
                        self.home.preflight.get(&p.id()),
                        Some(Err(ProviderError::NotInstalled))
                    )
            })
            .map(|p| p.id())
            .collect()
    }

    /// Whether enough startup state has finished to choose a provider for a deferred
    /// `xade <path>` session without waiting on lower-priority pending providers.
    pub(super) fn ready_for_new_session(&self) -> bool {
        if self.home.provider_pick.is_some_and(|p| self.available(p)) {
            return true;
        }
        if !self.last_provider_loaded {
            return false;
        }
        if self.home.pending.is_empty() {
            return true;
        }
        if let Some(last) = self.home.last_provider {
            if self.available(last) {
                return true;
            }
            if self.home.pending.contains(&last) {
                return false;
            }
        }
        self.providers
            .iter()
            .map(|p| p.id())
            .find(|id| self.home.pending.contains(id) || self.available(*id))
            .is_some_and(|id| self.available(id))
    }

    pub(super) fn maybe_create_deferred_session(&mut self) {
        if self.ready_for_new_session() {
            if let Some(ws_id) = self.deferred_new_session.take() {
                self.new_session_in(ws_id);
            }
        }
    }

    /// The providers a new session can use, in the app's provider order.
    pub fn selectable_providers(&self) -> Vec<ProviderId> {
        let mut ids: Vec<_> = self.providers.iter().map(|p| p.id()).collect();
        ids.retain(|p| self.available(*p));
        ids
    }

    /// The provider the next new session uses: the user's pick, else the latest Xade Code
    /// session's, else the first available one. `None` when none is available.
    pub fn new_provider(&self) -> Option<ProviderId> {
        let ids = self.selectable_providers();
        let usable = |p: &ProviderId| ids.contains(p);
        self.home
            .provider_pick
            .filter(usable)
            .or(self.home.last_provider.filter(usable))
            .or_else(|| ids.first().copied())
    }

    pub(super) fn load_last_provider(&self) {
        let (reader, bridge) = (self.reader.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            match reader.last_provider().await {
                Ok(p) => bridge.send(UiMsg::LastProvider(p)),
                Err(e) => {
                    read_failed(&bridge, crate::i18n::t().app.err_read_last_provider, &e);
                    bridge.send(UiMsg::LastProvider(None));
                }
            }
        });
    }

    /// The provider of a session the UI already knows (open, or on the current Home page).
    pub(super) fn provider_of(&self, id: SessionId) -> Option<ProviderId> {
        self.sessions
            .get(&id)
            .map(|vm| vm.session.provider_id)
            .or_else(|| {
                self.home
                    .cards
                    .iter()
                    .find(|c| c.session_id() == Some(id))
                    .map(|c| c.provider_id)
            })
    }

    /// Warns and returns true when session `id`'s provider is known and unavailable. A session
    /// whose provider is not known yet (a restored window) opens dormant and fails on Send.
    pub(super) fn blocked_by_provider(&mut self, id: SessionId) -> bool {
        let Some(text) = self.provider_of(id).and_then(|p| self.unavailable_text(p)) else {
            return false;
        };
        self.warn(text);
        true
    }
}
