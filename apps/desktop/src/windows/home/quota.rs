//! The provider quota chips in the top bar.

use super::*;
use crate::ui::effects;

/// A provider's quota chip: its symbol, then one bar pair per model group; with several groups
/// the pairs are narrower so the chip stays small. Gaps: symbol to bars, between pairs, after it.
pub(super) const QUOTA_SYMBOL: f32 = 16.0;

/// Horizontal padding inside a quota chip.
pub(super) const QUOTA_CHIP_PAD_X: f32 = 8.0;

/// Gap between the symbol and the bars.
const QUOTA_SYMBOL_GAP: f32 = 8.0;

pub(super) const QUOTA_PAIR_GAP: f32 = 4.0;

/// Gap between a 5h bar and its percentage text.
const QUOTA_PCT_GAP: f32 = 4.0;

pub(super) const QUOTA_SLOT_GAP: f32 = 8.0;

pub(super) fn quota_pair_width(pairs: usize) -> f32 {
    if pairs <= 1 {
        48.0
    } else {
        28.0
    }
}

/// Width reserved beside each 5h bar for its percentage text: "100%" in `TextStyle::Small`,
/// measured from the font.
pub(super) fn quota_pct_width(ui: &egui::Ui) -> f32 {
    ui.painter()
        .layout_no_wrap(
            "100%".to_owned(),
            egui::TextStyle::Small.resolve(ui.style()),
            theme::text_muted(),
        )
        .size()
        .x
}

/// The chip's own width for `groups` model groups (an empty one still draws a pair).
pub(super) fn quota_glyph_width(ui: &egui::Ui, groups: usize) -> f32 {
    let n = groups.max(1);
    let pair = quota_pair_width(n) + QUOTA_PCT_GAP + quota_pct_width(ui);
    2.0 * QUOTA_CHIP_PAD_X
        + QUOTA_SYMBOL
        + QUOTA_SYMBOL_GAP
        + n as f32 * pair
        + (n - 1) as f32 * QUOTA_PAIR_GAP
}

/// The chip plus the gap after it.
pub(super) fn quota_slot_width(ui: &egui::Ui, groups: usize) -> f32 {
    quota_glyph_width(ui, groups) + QUOTA_SLOT_GAP
}

/// How many glyphs, in order, fit in `room` once the centered toggle has its space.
pub(super) fn quota_groups_that_fit(room: f32, toggle: f32, widths: &[f32]) -> usize {
    let mut free = room - toggle - 24.0;
    let mut n = 0;
    for w in widths {
        if free < *w {
            break;
        }
        free -= w;
        n += 1;
    }
    n
}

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
pub(super) fn quota_groups(app: &App, provider: ProviderId) -> Vec<QuotaGroup> {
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

/// A provider's quota as a chip: its symbol, then per model group a 5h bar with its percentage
/// beside it over a hairline for the weekly window; the numbers and resets are in the tooltip.
/// Providers without groups are hidden by the top bar and never reach this. Returns where it is.
pub(super) fn quota_group(
    ui: &mut egui::Ui,
    provider: ProviderId,
    name: &str,
    groups: &[QuotaGroup],
) -> egui::Rect {
    let t = &crate::i18n::t().windows;
    let now = OffsetDateTime::now_utc();
    let height = super::top_bar::top_bar_item_height(ui);
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(quota_glyph_width(ui, groups.len()), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, theme::CHIP_RADIUS, theme::button_fill());
    let mid = rect.center().y;
    if let Some(tex) = crate::chat::conversation::company_symbol(ui.ctx(), provider) {
        let r = egui::Rect::from_center_size(
            egui::pos2(rect.left() + QUOTA_CHIP_PAD_X + QUOTA_SYMBOL / 2.0, mid),
            egui::vec2(QUOTA_SYMBOL, QUOTA_SYMBOL),
        );
        painter.image(
            tex.id(),
            r,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            crate::chat::conversation::company_symbol_tint(provider),
        );
    }
    let pairs = groups.len().max(1);
    let width = quota_pair_width(pairs);
    let pct_w = quota_pct_width(ui);
    let bars_left = rect.left() + QUOTA_CHIP_PAD_X + QUOTA_SYMBOL + QUOTA_SYMBOL_GAP;
    let pct_font = egui::TextStyle::Small.resolve(ui.style());
    for i in 0..pairs {
        let left = bars_left + i as f32 * (width + QUOTA_PCT_GAP + pct_w + QUOTA_PAIR_GAP);
        let fraction = |kind: QuotaKind| {
            groups
                .get(i)
                .and_then(|g| g.windows.iter().find(|q| q.kind == kind))
                .map_or(0.0, |q| (quota_pct(q, now) / 100.0).clamp(0.0, 1.0))
        };
        let bar = |y: f32, h: f32, fraction: f32| {
            let track =
                egui::Rect::from_min_size(egui::pos2(left, y - h / 2.0), egui::vec2(width, h));
            painter.rect_filled(track, 2.0, theme::border());
            let mut fill = track;
            fill.set_width(track.width() * fraction);
            painter.rect_filled(fill, 2.0, theme::usage_color(fraction));
        };
        let five_window = groups
            .get(i)
            .and_then(|g| g.windows.iter().find(|q| q.kind == QuotaKind::FiveHour));
        let five = fraction(QuotaKind::FiveHour);
        bar(mid, 5.0, five);
        bar(mid + 6.0, 2.0, fraction(QuotaKind::SevenDay));
        if let Some(q) = five_window {
            painter.text(
                egui::pos2(left + width + QUOTA_PCT_GAP, mid),
                egui::Align2::LEFT_CENTER,
                format!("{:.0}%", quota_pct(q, now)),
                pct_font.clone(),
                theme::text_muted(),
            );
        }
    }
    resp.on_hover_ui(|ui| {
        ui.label(RichText::new(name).strong());
        if groups.is_empty() {
            ui.label(t.quota_no_data_yet);
        }
        for g in groups {
            if !g.name.is_empty() {
                ui.label(RichText::new(&g.name).color(theme::text_muted()));
            }
            for kind in [QuotaKind::FiveHour, QuotaKind::SevenDay] {
                let label = match kind {
                    QuotaKind::FiveHour => t.quota_five_hour,
                    QuotaKind::SevenDay => t.quota_weekly,
                };
                ui.label(match g.windows.iter().find(|q| q.kind == kind) {
                    Some(q) => {
                        let used = (t.quota_used)(label, quota_pct(q, now));
                        match reset_text(q, now) {
                            Some(r) => format!("{used} \u{b7} {}", r.to_lowercase()),
                            None => used,
                        }
                    }
                    None => (t.quota_no_data)(label),
                });
            }
        }
    });
    rect
}

/// A window whose reset time has passed holds no usage any more.
pub(super) fn quota_pct(q: &QuotaWindow, now: OffsetDateTime) -> f32 {
    if q.resets_at.is_some_and(|at| at <= now) {
        0.0
    } else {
        q.utilization_pct
    }
}

/// Nothing once the window has ended: no session has started a new one, so there is no reset to
/// count down to.
pub(super) fn reset_text(q: &QuotaWindow, now: OffsetDateTime) -> Option<String> {
    let at = q.resets_at.filter(|at| *at > now)?;
    Some((crate::i18n::t().windows.quota_resets_in)(&duration_text(
        (at - now).whole_seconds(),
    )))
}

pub(super) fn duration_text(secs: i64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}
