//! What is known of each provider's quota, for the bottom bar and the theme's effect.

use super::*;
use crate::ui::effects;

/// What the theme's effect is told about each provider with models elsewhere, in its order.
pub(crate) fn providers_at_work(app: &App) -> [effects::Provider; effects::PROVIDERS] {
    let now = OffsetDateTime::now_utc();
    effects::ORDER.map(|provider| {
        let own = app.sessions.values();
        let mut open = own
            .filter(|vm| vm.session.provider_id == provider)
            .map(|vm| vm.shown_status())
            .filter(|s| !matches!(s, SessionStatus::Closed | SessionStatus::Error(_)))
            .peekable();
        let connected = open.peek().is_some();
        // Only read for those that show it.
        let groups = if connected {
            quota_groups(app, provider)
        } else {
            Vec::new()
        };
        let windows = groups.iter().flat_map(|g| &g.windows);
        effects::Provider {
            connected,
            busy: open.any(|s| matches!(s, SessionStatus::Streaming | SessionStatus::Starting)),
            // The fullest, when it has one for each group of models.
            quota: windows
                .filter(|q| q.kind == QuotaKind::FiveHour)
                .map(|q| (quota_pct(q, now) / 100.0).clamp(0.0, 1.0))
                .reduce(f32::max),
        }
    })
}

/// Everything known about one provider's quota: the windows its events reported (one unnamed
/// group) and the named groups it answered on request.
pub(crate) fn quota_groups(app: &App, provider: ProviderId) -> Vec<QuotaGroup> {
    let mut out = Vec::new();
    let events: Vec<QuotaWindow> = app
        .quota
        .iter()
        .filter(|(p, _)| *p == provider)
        .map(|(_, w)| w.clone())
        .collect();
    if !events.is_empty() {
        out.push(QuotaGroup {
            name: String::new(),
            windows: events,
        });
    }
    out.extend(
        app.provider_quota
            .get(&provider)
            .cloned()
            .unwrap_or_default(),
    );
    out
}

/// A window whose reset time has passed holds no usage any more.
pub(crate) fn quota_pct(q: &QuotaWindow, now: OffsetDateTime) -> f32 {
    if q.resets_at.is_some_and(|at| at <= now) {
        0.0
    } else {
        q.utilization_pct
    }
}

/// Nothing once the window has ended: no session has started a new one, so there is no reset to
/// count down to.
pub(crate) fn reset_text(q: &QuotaWindow, now: OffsetDateTime) -> Option<String> {
    let at = q.resets_at.filter(|at| *at > now)?;
    Some((crate::i18n::t().windows.quota_resets_in)(&duration_text(
        (at - now).whole_seconds(),
    )))
}

pub(crate) fn duration_text(secs: i64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}
