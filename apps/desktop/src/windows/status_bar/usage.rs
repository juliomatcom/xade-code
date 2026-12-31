//! The providers in the bottom bar: each is its company mark with a health dot, and how much of
//! its quota is used, for those that report it.

use egui::RichText;
use time::OffsetDateTime;
use xade_core::{ProviderError, ProviderId, QuotaGroup, QuotaKind, QuotaWindow};

use super::small_width;
use crate::app::App;
use crate::settings::theme;
use crate::windows::home::quota::{duration_text, quota_groups, quota_pct, reset_text};

const ICON: f32 = 14.0;
/// Between two providers.
const GAP: f32 = 14.0;
/// Between the parts of one, and between its model groups.
const PART_GAP: f32 = 6.0;
const GROUP_GAP: f32 = 10.0;
/// A provider with one bar, and one with a bar for each of its model groups.
const BAR: f32 = 36.0;
const NARROW_BAR: f32 = 24.0;
const BAR_HEIGHT: f32 = 5.0;
/// The weekly limit is a hairline under the session's bar.
const WEEKLY_HEIGHT: f32 = 2.0;

/// How much each provider shows, from all of it down to what a narrow bar has room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Detail {
    /// Only the mark and its health.
    Mark,
    /// Also the bars and how much is used.
    Used,
    /// Also when it starts again.
    Reset,
}

/// One model group's bars and numbers.
struct Meter {
    /// Used of the window the bar and the number show, from 0 to 1.
    used: f32,
    pct: String,
    resets: Option<String>,
    /// Used of the weekly limit, when the bar shows the session's.
    weekly: Option<f32>,
}

impl Meter {
    /// The session's window leads; a group that reports only a weekly one leads with that.
    fn of(group: &QuotaGroup, now: OffsetDateTime) -> Option<Meter> {
        let find = |kind| group.windows.iter().find(|w| w.kind == kind);
        let share = |w: &QuotaWindow| (quota_pct(w, now) / 100.0).clamp(0.0, 1.0);
        let (session, weekly) = (find(QuotaKind::FiveHour), find(QuotaKind::SevenDay));
        let main = session.or(weekly)?;
        Some(Meter {
            used: share(main),
            pct: format!("{:.0}%", quota_pct(main, now)),
            resets: main
                .resets_at
                .filter(|at| *at > now)
                .map(|at| duration_text((at - now).whole_seconds())),
            weekly: session.and(weekly).map(share),
        })
    }
}

/// One available provider. Only its tooltip may carry the account label.
pub(super) struct ProviderView {
    id: ProviderId,
    name: String,
    account: Option<String>,
    health: egui::Color32,
    groups: Vec<QuotaGroup>,
    meters: Vec<Meter>,
}

impl ProviderView {
    fn bar_width(&self) -> f32 {
        if self.meters.len() > 1 {
            NARROW_BAR
        } else {
            BAR
        }
    }

    /// The times stand beside a single bar; those of several groups are in the tooltip.
    fn resets<'a>(&self, meter: &'a Meter, detail: Detail) -> Option<&'a str> {
        let shown = detail == Detail::Reset && self.meters.len() == 1;
        meter.resets.as_deref().filter(|_| shown)
    }

    fn width(&self, ui: &egui::Ui, detail: Detail) -> f32 {
        if detail == Detail::Mark || self.meters.is_empty() {
            return ICON;
        }
        let meters = self.meters.iter().map(|m| {
            let resets = self.resets(m, detail);
            self.bar_width()
                + PART_GAP
                + small_width(ui, &m.pct)
                + resets.map_or(0.0, |r| PART_GAP + small_width(ui, r))
        });
        let gaps = GROUP_GAP * (self.meters.len() - 1) as f32;
        ICON + PART_GAP + gaps + meters.sum::<f32>()
    }

    /// What a click opens, for this provider, and the same as the bars in words.
    fn label(&self) -> String {
        let opens = crate::i18n::t().windows.bar_provider_status;
        let parts = self.meters.iter().flat_map(|m| {
            [Some(m.pct.as_str()), m.resets.as_deref()]
                .into_iter()
                .flatten()
        });
        let shown: Vec<&str> = std::iter::once(self.name.as_str()).chain(parts).collect();
        format!("{opens}: {}", shown.join(" "))
    }
}

fn health(app: &App, id: ProviderId) -> egui::Color32 {
    if app.home.pending.contains(&id) {
        return theme::indicator_warn();
    }
    match app.home.preflight.get(&id) {
        Some(Err(ProviderError::NotLoggedIn)) => theme::indicator_warn(),
        Some(Err(_)) => theme::indicator_danger(),
        _ => theme::indicator_ok(),
    }
}

pub(super) fn views(app: &App) -> Vec<ProviderView> {
    let now = OffsetDateTime::now_utc();
    app.providers
        .iter()
        .filter(|p| app.available(p.id()))
        .map(|p| {
            let groups = quota_groups(app, p.id());
            ProviderView {
                id: p.id(),
                name: p.display_name().to_string(),
                account: p.account_label(),
                health: health(app, p.id()),
                meters: groups.iter().filter_map(|g| Meter::of(g, now)).collect(),
                groups,
            }
        })
        .collect()
}

/// The width of all of them.
pub(super) fn width(ui: &egui::Ui, views: &[ProviderView], detail: Detail) -> f32 {
    let gaps = GAP * views.len().saturating_sub(1) as f32;
    gaps + views.iter().map(|v| v.width(ui, detail)).sum::<f32>()
}

/// Draws them from left to right; whether one was clicked.
pub(super) fn show(ui: &mut egui::Ui, views: &[ProviderView], detail: Detail) -> bool {
    let row_h = ui.spacing().interact_size.y;
    let mut clicked = false;
    ui.spacing_mut().item_spacing.x = 0.0;
    for (i, view) in views.iter().enumerate() {
        if i > 0 {
            ui.add_space(GAP);
        }
        let size = egui::vec2(view.width(ui, detail), row_h);
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            paint(ui, rect, view, detail, resp.hovered());
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, view.label()));
        clicked |= resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_ui(|ui| tooltip(ui, view))
            .clicked();
    }
    clicked
}

fn paint(ui: &egui::Ui, rect: egui::Rect, view: &ProviderView, detail: Detail, hovered: bool) {
    let painter = ui.painter();
    let color = if hovered {
        theme::text()
    } else {
        theme::text_muted()
    };
    let mid = rect.center().y;
    let icon = egui::Rect::from_center_size(
        egui::pos2(rect.left() + ICON / 2.0, mid),
        egui::Vec2::splat(ICON),
    );
    if let Some(tex) = crate::chat::conversation::company_symbol_mono(ui.ctx(), view.id) {
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(tex.id(), icon, whole, color);
    }
    painter.circle_filled(icon.right_bottom(), 3.0, theme::bg_status());
    painter.circle_filled(icon.right_bottom(), 2.5, view.health);
    if detail == Detail::Mark {
        return;
    }
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut x = icon.right() + PART_GAP;
    let text = |x: &mut f32, text: &str, color| {
        let galley = painter.layout_no_wrap(text.to_owned(), font.clone(), color);
        let at = egui::pos2(*x, mid - galley.size().y / 2.0);
        *x += galley.size().x;
        painter.galley(at, galley, color);
    };
    for meter in &view.meters {
        let bar = |y: f32, height: f32, used: f32| {
            let track = egui::Rect::from_min_size(
                egui::pos2(x, y - height / 2.0),
                egui::vec2(view.bar_width(), height),
            );
            painter.rect_filled(track, egui::CornerRadius::ZERO, theme::border_strong());
            let mut fill = track;
            fill.set_width(track.width() * used);
            painter.rect_filled(fill, egui::CornerRadius::ZERO, theme::usage_color(used));
        };
        match meter.weekly {
            Some(weekly) => {
                bar(mid - 1.5, BAR_HEIGHT, meter.used);
                bar(mid + 4.0, WEEKLY_HEIGHT, weekly);
            }
            None => bar(mid, BAR_HEIGHT, meter.used),
        }
        x += view.bar_width() + PART_GAP;
        text(&mut x, &meter.pct, theme::text());
        if let Some(resets) = view.resets(meter, detail) {
            x += PART_GAP;
            text(&mut x, resets, theme::text_muted());
        }
        x += GROUP_GAP;
    }
}

/// The name and account, every limit with its reset, and what a click opens.
fn tooltip(ui: &mut egui::Ui, view: &ProviderView) {
    let t = &crate::i18n::t().windows;
    let now = OffsetDateTime::now_utc();
    ui.label(RichText::new(&view.name).strong());
    if let Some(account) = &view.account {
        ui.label(RichText::new(account).color(theme::text_muted()));
    }
    for group in &view.groups {
        if !group.name.is_empty() {
            ui.label(RichText::new(&group.name).color(theme::text_muted()));
        }
        for kind in [QuotaKind::FiveHour, QuotaKind::SevenDay] {
            let label = match kind {
                QuotaKind::FiveHour => t.quota_five_hour,
                QuotaKind::SevenDay => t.quota_weekly,
            };
            ui.label(match group.windows.iter().find(|w| w.kind == kind) {
                Some(window) => {
                    let used = (t.quota_used)(label, quota_pct(window, now));
                    match reset_text(window, now) {
                        Some(reset) => format!("{used} \u{b7} {}", reset.to_lowercase()),
                        None => used,
                    }
                }
                None => (t.quota_no_data)(label),
            });
        }
    }
    ui.label(
        RichText::new(t.bar_provider_status)
            .small()
            .color(theme::text_muted()),
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn window(kind: QuotaKind, pct: f32, resets_in: Option<i64>) -> QuotaWindow {
        // Half a minute more, so the minutes shown do not change while the test runs.
        let at = |secs| OffsetDateTime::now_utc() + time::Duration::seconds(secs + 30);
        QuotaWindow {
            kind,
            utilization_pct: pct,
            resets_at: resets_in.map(at),
        }
    }

    fn view(groups: Vec<Vec<QuotaWindow>>) -> ProviderView {
        let now = OffsetDateTime::now_utc();
        let named = |windows| QuotaGroup {
            name: String::new(),
            windows,
        };
        let groups: Vec<QuotaGroup> = groups.into_iter().map(named).collect();
        ProviderView {
            id: ProviderId::Codex,
            name: "Codex".into(),
            account: None,
            health: theme::indicator_ok(),
            meters: groups.iter().filter_map(|g| Meter::of(g, now)).collect(),
            groups,
        }
    }

    /// The texts and the bars (track or fill) `views` draws.
    fn drawn(views: &[ProviderView], detail: Detail) -> (Vec<String>, Vec<egui::Rect>) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let expected = width(ui, views, detail);
            let used = ui.horizontal(|ui| show(ui, views, detail)).response.rect;
            assert!((used.width() - expected).abs() < 0.5, "{used:?} {expected}");
        });
        out.textures_delta.clear();
        let (mut texts, mut bars) = (Vec::new(), Vec::new());
        fn walk(s: &egui::Shape, t: &mut Vec<String>, b: &mut Vec<egui::Rect>) {
            match s {
                egui::Shape::Text(x) => t.push(x.galley.text().to_string()),
                egui::Shape::Rect(r) if r.rect.height() <= BAR_HEIGHT => b.push(r.rect),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t, b)),
                _ => {}
            }
        }
        out.shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut texts, &mut bars));
        (texts, bars)
    }

    #[test]
    fn the_session_leads_with_its_use_and_reset_over_the_weekly_line() {
        use QuotaKind::{FiveHour, SevenDay};
        let views = [view(vec![vec![
            window(FiveHour, 25.0, Some(3 * 3600 + 52 * 60)),
            window(SevenDay, 50.0, Some(6 * 86_400)),
        ]])];
        let (texts, bars) = drawn(&views, Detail::Reset);
        assert_eq!(texts, ["25%", "3h 52m"], "no name");
        let widths: Vec<f32> = bars.iter().map(|b| b.width()).collect();
        assert_eq!(widths, [BAR, BAR * 0.25, BAR, BAR * 0.5]);
        assert!(bars[0].max.y < bars[2].min.y, "the two do not touch");
        assert_eq!(drawn(&views, Detail::Used).0, ["25%"]);
        let (texts, bars) = drawn(&views, Detail::Mark);
        assert!(texts.is_empty() && bars.is_empty());
        assert_eq!(views[0].label(), "Provider status: Codex 25% 3h 52m");
    }

    #[test]
    fn a_weekly_limit_alone_leads_and_an_ended_window_is_empty_with_no_reset() {
        let weekly = view(vec![vec![window(
            QuotaKind::SevenDay,
            30.0,
            Some(2 * 86_400 + 3600),
        )]]);
        let (texts, bars) = drawn(&[weekly], Detail::Reset);
        assert_eq!(texts, ["30%", "2d 1h"]);
        assert_eq!(bars.len(), 2, "one track and its fill");
        let ended = view(vec![vec![window(QuotaKind::FiveHour, 90.0, Some(-3600))]]);
        assert_eq!(drawn(&[ended], Detail::Reset).0, ["0%"]);
    }

    #[test]
    fn several_groups_draw_a_bar_each_and_no_quota_draws_only_the_mark() {
        let session = |pct| vec![window(QuotaKind::FiveHour, pct, Some(3600))];
        let views = [view(vec![session(10.0), session(80.0)]), view(vec![])];
        let (texts, bars) = drawn(&views, Detail::Reset);
        assert_eq!(texts, ["10%", "80%"]);
        assert_eq!(bars.len(), 4);
        assert_eq!(bars[0].width(), NARROW_BAR);
    }
}
