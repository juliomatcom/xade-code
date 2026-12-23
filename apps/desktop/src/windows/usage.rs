//! The Usage window: tokens, cost and activity by day, provider, model and workspace, read by
//! `App::refresh_usage` only while the window is open.

mod charts;
mod summary;

use std::sync::Arc;
use std::time::Instant;

use chrono::{Datelike, Days, NaiveDate};
use egui::{Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke};
use xade_core::{AgentProvider, ProviderId, WorkspaceId};
use xade_store::UsageReport;

use self::charts::{Column, Row, Slice};
pub use self::summary::LOADED_DAYS;
use self::summary::{slot, summarize, used_providers, weekday, Period, Summary, Totals, ORDER};
use crate::chat::composer::meters::fmt_tokens;
use crate::settings::theme;
use crate::ui::{controls, loading};
use crate::windows::database::tab_item;
use crate::windows::header;

/// Rows of a short list beside a chart.
const TOP: usize = 5;
/// Below this width cards stack.
const NARROW: f32 = 800.0;
/// Below this width the filters take a row of their own.
const NARROW_TOOLBAR: f32 = 960.0;
const SPACING: f32 = 8.0;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Overview,
    Cost,
    Providers,
    Workspaces,
    Activity,
}

/// The window's filters and the last figures read.
#[derive(Default)]
pub struct UsageVm {
    /// Id of the latest read asked for; an answer to an older one is dropped.
    pub gen: u64,
    pub in_flight: bool,
    pub error: Option<String>,
    pub last_updated: Option<Instant>,
    report: Option<UsageReport>,
    /// Worked out from `report` once per change of it or of a filter, not every frame.
    summary: Option<Summary>,
    tab: Tab,
    period: Period,
    provider: Option<ProviderId>,
}

impl UsageVm {
    pub fn set_report(&mut self, report: UsageReport) {
        self.report = Some(report);
        self.summary = None;
        self.error = None;
    }
}

/// What every tab draws from.
struct View<'a> {
    s: &'a Summary,
    period: Period,
    workspaces: &'a [(WorkspaceId, String)],
    name: &'a dyn Fn(ProviderId) -> &'static str,
}

pub fn show(ui: &mut egui::Ui, vm: &mut UsageVm, agents: &[Arc<dyn AgentProvider>]) {
    let t = &crate::i18n::t().usage;
    let name = &|id| {
        agents
            .iter()
            .find(|p| p.id() == id)
            .map_or(crate::i18n::t().app.provider_fallback, |p| p.display_name())
    };
    header::header(ui, &|ui| controls::header_badge(ui, t.title), |ui| {
        ui.add(egui::Label::new(RichText::new(t.heading).strong()).truncate());
    });
    toolbar(ui, vm, name);
    egui::Frame::new()
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            // Also when trying again after a failure: nothing to show yet either way.
            if vm.in_flight && vm.report.is_none() {
                loading::show_over(ui, ui.available_rect_before_wrap(), t.loading);
                return;
            }
            if let Some(e) = &vm.error {
                ui.label(RichText::new((t.error)(e)).color(theme::danger()));
            }
            let Some(report) = &vm.report else {
                return;
            };
            if report.turns.is_empty() && report.activity.is_empty() {
                ui.label(RichText::new(t.empty).color(theme::text_muted()));
                return;
            }
            let s = vm
                .summary
                .get_or_insert_with(|| summarize(report, vm.period, vm.provider, today()));
            let view = View {
                s,
                period: vm.period,
                workspaces: &report.workspaces,
                name,
            };
            egui::ScrollArea::vertical()
                .id_salt(("usage", vm.tab as u8))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = SPACING;
                    match vm.tab {
                        Tab::Overview => overview(ui, &view),
                        Tab::Cost => cost(ui, &view),
                        Tab::Providers => providers(ui, &view),
                        Tab::Workspaces => workspaces(ui, &view),
                        Tab::Activity => activity(ui, &view),
                    }
                });
        });
}

fn toolbar(ui: &mut egui::Ui, vm: &mut UsageVm, name: &dyn Fn(ProviderId) -> &'static str) {
    let t = &crate::i18n::t().usage;
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let narrow = ui.available_width() < NARROW_TOOLBAR;
            ui.horizontal(|ui| {
                for (tab, label) in [
                    (Tab::Overview, t.tab_overview),
                    (Tab::Cost, t.tab_cost),
                    (Tab::Providers, t.tab_providers),
                    (Tab::Workspaces, t.tab_workspaces),
                    (Tab::Activity, t.tab_activity),
                ] {
                    if tab_item(ui, ("usage_tab", tab as u8), vm.tab == tab, label) {
                        vm.tab = tab;
                    }
                }
                if !narrow {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            provider_filter(ui, vm, name);
                            // Right to left, so the shortest period ends up first.
                            for period in Period::ALL.into_iter().rev() {
                                period_button(ui, vm, period);
                            }
                        });
                    });
                }
            });
            if narrow {
                ui.horizontal(|ui| {
                    for period in Period::ALL {
                        period_button(ui, vm, period);
                    }
                    provider_filter(ui, vm, name);
                });
            }
        });
}

fn period_button(ui: &mut egui::Ui, vm: &mut UsageVm, period: Period) {
    let t = &crate::i18n::t().usage;
    let label = match period {
        Period::Week => t.week,
        Period::Month => t.month,
        Period::Quarter => t.quarter,
        Period::Year => t.year,
    };
    if ui.selectable_label(vm.period == period, label).clicked() {
        vm.period = period;
        vm.summary = None;
    }
}

fn provider_filter(ui: &mut egui::Ui, vm: &mut UsageVm, name: &dyn Fn(ProviderId) -> &'static str) {
    let all = crate::i18n::t().usage.all_providers;
    let mut picked = vm.provider;
    let combo = egui::ComboBox::from_id_salt("usage_provider")
        .selected_text(picked.map_or(all, name))
        .width(120.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut picked, None, all);
            for p in vm.report.iter().flat_map(used_providers) {
                ui.selectable_value(&mut picked, Some(p), name(p));
            }
        });
    let label = crate::i18n::t().usage.col_provider;
    combo
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, label));
    if picked != vm.provider {
        vm.provider = picked;
        vm.summary = None;
    }
}

// Tabs

fn overview(ui: &mut egui::Ui, v: &View) {
    let t = &crate::i18n::t().usage;
    let (now, before) = (&v.s.totals, &v.s.previous);
    // Compared only with a period that was counted from start to end.
    let tracked = v.s.previous_tracked;
    let cost_change = change(now.cost, before.cost).filter(|_| tracked);
    let tokens_change = change(now.tokens() as f64, before.tokens() as f64).filter(|_| tracked);
    let cost_sub = match (now.known_cost(), &cost_change) {
        (None, _) => t.not_reported,
        (_, Some(change)) => change,
        _ => t.cost_not_a_bill,
    };
    tiles(
        ui,
        [
            (t.cost, cost_text(now), cost_sub.into()),
            (
                t.tokens,
                compact(now.tokens()),
                tokens_change.unwrap_or_default(),
            ),
            (
                t.col_cache,
                compact(now.cache_read),
                format!("{}: {}", t.from_cache, percent(now.cache_share())),
            ),
            (
                t.prompts,
                thousands(now.prompts),
                change(now.prompts as f64, before.prompts as f64).unwrap_or_default(),
            ),
            (
                t.active_days,
                (t.days_of)(v.s.active_days, v.period.days()),
                format!("{}: {}", t.streak, (t.days)(v.s.streak)),
            ),
        ],
    );
    cards(ui, [tokens_title(v), t.cost_by_provider], |ui, i| {
        if i == 0 {
            tokens_chart(ui, v);
        } else {
            provider_cost_chart(ui, v);
        }
    });
    let all = now.tokens() as f64;
    cards(ui, [t.by_provider, t.by_workspace], |ui, i| {
        if i == 0 {
            let rows = v.s.providers.iter().map(|(p, totals)| {
                let value = totals.tokens();
                ((v.name)(*p).into(), color(*p), value as f64, compact(value))
            });
            bars(ui, [t.col_provider, t.col_tokens], all, rows);
        } else {
            let rows = v.s.workspaces.iter().take(TOP).map(|(id, w)| {
                let value = w.totals.tokens();
                (
                    v.workspace(*id),
                    theme::accent(),
                    value as f64,
                    compact(value),
                )
            });
            bars(ui, [t.col_workspace, t.col_tokens], all, rows);
        }
    });
    cards(ui, [t.cache_by_provider, t.prompts_5_weeks], |ui, i| {
        if i == 0 {
            cache_table(ui, v);
        } else {
            month_calendar(ui, v.s);
        }
    });
    ui.label(RichText::new(t.how_title).small().strong());
    for line in t.how_counted {
        note(ui, line);
    }
    if v.s.bins.iter().any(|b| b.estimated) {
        note(ui, t.how_estimated);
    }
}

fn cost(ui: &mut egui::Ui, v: &View) {
    let t = &crate::i18n::t().usage;
    let s = v.s;
    let Some(total) = s.totals.known_cost() else {
        ui.label(RichText::new(t.cost_empty).color(theme::text_muted()));
        return;
    };
    let highest = s
        .top_cost_day
        .map(|(day, c)| (t.highest_day)(&usd(c), &date(day)));
    tiles(
        ui,
        [
            (t.cost, usd(total), t.cost_not_a_bill.into()),
            (
                t.per_active_day,
                usd(total / s.costed_days.max(1) as f64),
                highest.unwrap_or_default(),
            ),
            (
                t.per_turn,
                usd(total / s.totals.costed_turns as f64),
                (t.costed_turns)(&thousands(s.totals.costed_turns)),
            ),
            (
                t.from_cache,
                percent(s.totals.cache_share()),
                t.from_cache_sub.into(),
            ),
        ],
    );
    let title = match v.period {
        Period::Year => t.cost_per_week,
        _ => t.cost_per_day,
    };
    card(ui, title, |ui| provider_cost_chart(ui, v));
    cards(ui, [t.by_model, t.by_workspace], |ui, i| {
        if i == 0 {
            let mut rows: Vec<_> = s
                .models
                .iter()
                .filter_map(|((p, model), totals)| {
                    Some((model.clone(), color(*p), totals.known_cost()?))
                })
                .collect();
            cost_pie(ui, s);
            cost_bars(ui, t.col_model, total, &mut rows);
        } else {
            let mut rows: Vec<_> = s
                .workspaces
                .iter()
                .filter_map(|(id, w)| {
                    // Not the accent: green reads as good, and this is spending.
                    Some((
                        v.workspace(*id),
                        theme::text_muted(),
                        w.totals.known_cost()?,
                    ))
                })
                .collect();
            cost_bars(ui, t.col_workspace, total, &mut rows);
        }
    });
    note(ui, t.cost_note);
}

fn providers(ui: &mut egui::Ui, v: &View) {
    let t = &crate::i18n::t().usage;
    let all = v.s.totals.tokens() as f64;
    let figures = |totals: &Totals| {
        vec![
            charts::share_text(totals.tokens() as f64, all),
            compact(totals.input),
            compact(totals.output),
            compact(totals.cache_read),
        ]
    };
    let max = |totals: &mut dyn Iterator<Item = u64>| totals.max().unwrap_or(0).max(1) as f32;

    cards(ui, [t.tokens, t.prompts], |ui, i| {
        if i == 0 {
            provider_pie(ui, v, Totals::tokens, compact);
        } else {
            provider_pie(ui, v, |totals| totals.prompts, thousands);
        }
    });

    let most = max(&mut v.s.providers.iter().map(|(_, t)| t.tokens()));
    let rows: Vec<Row> =
        v.s.providers
            .iter()
            .map(|(p, totals)| {
                let mut values = figures(totals);
                values.extend([thousands(totals.prompts), cost_text(totals)]);
                Row {
                    name: (v.name)(*p).into(),
                    swatch: Some(color(*p)),
                    bar: vec![(color(*p), totals.tokens() as f32 / most)],
                    values,
                }
            })
            .collect();
    card(ui, t.by_provider, |ui| {
        let heads = [
            t.col_provider,
            t.col_share,
            t.col_input,
            t.col_output,
            t.col_cache,
            t.col_prompts,
            t.col_cost,
        ];
        charts::table(ui, Some(&heads), &rows);
    });

    let most = max(&mut v.s.models.iter().map(|(_, t)| t.tokens()));
    let rows: Vec<Row> =
        v.s.models
            .iter()
            .map(|((p, model), totals)| {
                let mut values = figures(totals);
                values.push(cost_text(totals));
                Row {
                    name: model.clone(),
                    swatch: Some(color(*p)),
                    bar: vec![(color(*p), totals.tokens() as f32 / most)],
                    values,
                }
            })
            .collect();
    card(ui, t.by_model, |ui| {
        let heads = [
            t.col_model,
            t.col_share,
            t.col_input,
            t.col_output,
            t.col_cache,
            t.col_cost,
        ];
        charts::table(ui, Some(&heads), &rows);
    });
}

fn workspaces(ui: &mut egui::Ui, v: &View) {
    let t = &crate::i18n::t().usage;
    let all = v.s.totals.tokens() as f64;
    let most =
        v.s.workspaces
            .first()
            .map_or(1, |(_, w)| w.totals.tokens().max(1)) as f32;
    let rows: Vec<Row> =
        v.s.workspaces
            .iter()
            .map(|(id, w)| Row {
                name: v.workspace(*id),
                swatch: None,
                bar: ORDER
                    .iter()
                    .zip(w.tokens)
                    .map(|(p, n)| (color(*p), n as f32 / most))
                    .collect(),
                values: vec![
                    compact(w.totals.tokens()),
                    charts::share_text(w.totals.tokens() as f64, all),
                    thousands(w.totals.prompts),
                    cost_text(&w.totals),
                    date(w.last_day),
                ],
            })
            .collect();
    card(ui, t.by_workspace, |ui| {
        legend(ui, v, |totals| totals.tokens() > 0);
        let heads = [
            t.col_workspace,
            t.col_tokens,
            t.col_share,
            t.col_prompts,
            t.col_cost,
            t.col_last_active,
        ];
        charts::table(ui, Some(&heads), &rows);
    });
}

fn activity(ui: &mut egui::Ui, v: &View) {
    let t = &crate::i18n::t().usage;
    let s = v.s;
    let (busiest, busiest_day) = s
        .busiest_day
        .map_or(("0".into(), String::new()), |(day, n)| {
            (thousands(n), long_date(day))
        });
    let peak = (0..24)
        .map(|h| (s.hours.iter().map(|day| day[h]).sum::<u64>(), h))
        .max_by_key(|&(n, h)| (n, std::cmp::Reverse(h)))
        .filter(|(n, _)| *n > 0)
        .map_or("\u{2013}".into(), |(_, h)| format!("{h:02}:00"));
    let per_prompt = s.totals.tool_calls as f64 / s.totals.prompts.max(1) as f64;
    tiles(
        ui,
        [
            (
                t.streak,
                (t.days)(s.streak),
                (t.longest_streak)(s.longest_streak),
            ),
            (t.busiest_day, busiest, busiest_day),
            (t.peak_hour, peak, t.peak_hour_sub.into()),
            (
                t.tool_calls,
                thousands(s.totals.tool_calls),
                (t.per_prompt)(&format!("{per_prompt:.1}")),
            ),
        ],
    );
    card(ui, t.prompts_26_weeks, |ui| {
        const WEEKS: usize = 26;
        let monday = s.today - weekday(s.today) as i64 - 7 * (WEEKS as i64 - 1);
        let day = |row: usize, col: usize| monday + (col * 7 + row) as i64;
        charts::cells(
            ui,
            7,
            WEEKS,
            |row, col| prompts_on(s, day(row, col)),
            |row| t.weekdays[row].into(),
            |col| {
                // Named at the first week that starts in it.
                let month = calendar(day(0, col)).month0();
                (col == 0 || calendar(day(0, col - 1)).month0() != month)
                    .then(|| t.months[month as usize].into())
            },
            |row, col, n| (t.cell_tip)(&long_date(day(row, col)), n),
        );
    });
    card(ui, t.when_you_work, |ui| {
        charts::cells(
            ui,
            7,
            24,
            |row, hour| Some(s.hours[row][hour]),
            |row| t.weekdays[row].into(),
            |hour| hour.is_multiple_of(3).then(|| format!("{hour:02}:00")),
            |row, hour, n| (t.cell_tip)(&format!("{} {hour:02}:00", t.weekdays[row]), n),
        );
    });
}

// Parts

impl View<'_> {
    fn workspace(&self, id: WorkspaceId) -> String {
        self.workspaces
            .iter()
            .find(|(w, _)| *w == id)
            .map_or(crate::i18n::t().usage.removed_workspace.into(), |(_, n)| {
                n.clone()
            })
    }
}

/// The last five weeks as a calendar, a week per row.
fn month_calendar(ui: &mut egui::Ui, s: &Summary) {
    let t = &crate::i18n::t().usage;
    const WEEKS: usize = 5;
    let monday = s.today - weekday(s.today) as i64 - 7 * (WEEKS as i64 - 1);
    let day = |row: usize, col: usize| monday + (row * 7 + col) as i64;
    charts::cells(
        ui,
        WEEKS,
        7,
        |row, col| prompts_on(s, day(row, col)),
        |row| date(day(row, 0)),
        |col| Some(t.weekdays[col].into()),
        |row, col, n| (t.cell_tip)(&long_date(day(row, col)), n),
    );
}

/// `None` for a day still to come.
fn prompts_on(s: &Summary, day: i64) -> Option<u64> {
    (day <= s.today).then(|| s.prompts.get(&day).copied().unwrap_or(0))
}

fn tokens_title(v: &View) -> &'static str {
    let t = &crate::i18n::t().usage;
    match v.period {
        Period::Year => t.tokens_per_week,
        _ => t.tokens_per_day,
    }
}

fn tokens_chart(ui: &mut egui::Ui, v: &View) {
    legend(ui, v, |totals| totals.tokens() > 0);
    if v.s.bins.iter().any(|b| b.estimated) {
        note(ui, crate::i18n::t().usage.estimated_note);
    }
    provider_columns(
        ui,
        v,
        |b| b.estimated,
        |b| b.tokens.map(|n| n as f64),
        |n| compact(n as u64),
    );
}

fn provider_cost_chart(ui: &mut egui::Ui, v: &View) {
    let t = &crate::i18n::t().usage;
    if v.s.totals.known_cost().is_none() {
        note(ui, t.cost_empty);
        return;
    }
    legend(ui, v, |totals| totals.known_cost().is_some());
    if let Some(day) = v.s.tracked_since {
        note(ui, &(t.counted_since)(&date(day)));
    }
    provider_columns(ui, v, |_| false, |b| b.cost, usd);
}

/// The period's columns, stacked by provider; `estimated` tells which hold estimates.
fn provider_columns(
    ui: &mut egui::Ui,
    v: &View,
    estimated: impl Fn(&summary::Bin) -> bool,
    values: impl Fn(&summary::Bin) -> [f64; ORDER.len()],
    text: impl Fn(f64) -> String,
) {
    let bins = &v.s.bins;
    let columns: Vec<Column> = bins
        .iter()
        .map(|b| Column {
            parts: ORDER.map(color).into_iter().zip(values(b)).collect(),
        })
        .collect();
    charts::columns(
        ui,
        &columns,
        &text,
        |i| date(bins[i].last_day),
        |ui, i| {
            let bin = &bins[i];
            ui.strong(span(bin));
            for (p, n) in ORDER.into_iter().zip(values(bin)).filter(|(_, n)| *n > 0.0) {
                key(ui, color(p), &format!("{}  {}", (v.name)(p), text(n)));
            }
            if estimated(bin) {
                note(ui, crate::i18n::t().usage.estimated);
            }
        },
    );
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).small().color(theme::text_muted()));
}

/// The providers of the period that `shown` picks by their totals.
fn legend(ui: &mut egui::Ui, v: &View, shown: impl Fn(&Totals) -> bool) {
    ui.horizontal_wrapped(|ui| {
        for p in ORDER {
            if v.s.providers.iter().any(|(used, t)| *used == p && shown(t)) {
                key(ui, color(p), (v.name)(p));
            }
        }
    });
}

fn key(ui: &mut egui::Ui, color: Color32, label: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), Sense::hover());
        ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
        ui.label(RichText::new(label).small());
    });
}

fn frame(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let background = ui.painter().add(egui::Shape::Noop);
    let rect = padded(ui, add);
    ui.painter().set(background, surface(rect));
}

/// A card's content without its background; returns the card's rectangle.
fn padded(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> egui::Rect {
    egui::Frame::new()
        .inner_margin(Margin::same(11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        })
        .response
        .rect
}

fn surface(rect: egui::Rect) -> egui::epaint::RectShape {
    egui::epaint::RectShape::new(
        rect,
        CornerRadius::same(theme::CARD_RADIUS),
        theme::bg_sidebar(),
        Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    )
}

fn card_title(ui: &mut egui::Ui, title: &str) {
    ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
}

fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    frame(ui, |ui| {
        card_title(ui, title);
        add(ui);
    });
}

/// A card per title in equal columns, all as tall as the tallest; a stack when the window is
/// narrow.
fn cards<const N: usize>(
    ui: &mut egui::Ui,
    titles: [&str; N],
    mut add: impl FnMut(&mut egui::Ui, usize),
) {
    if ui.available_width() < NARROW {
        for (i, title) in titles.iter().enumerate() {
            card(ui, title, |ui| add(ui, i));
        }
        return;
    }
    ui.spacing_mut().item_spacing.x = SPACING;
    // Painted once every height is known, under the content.
    let backgrounds = titles.map(|_| ui.painter().add(egui::Shape::Noop));
    let mut rects = [egui::Rect::NOTHING; N];
    ui.columns(N, |columns| {
        for (i, ui) in columns.iter_mut().enumerate() {
            rects[i] = padded(ui, |ui| {
                card_title(ui, titles[i]);
                add(ui, i);
            });
        }
    });
    let bottom = rects.iter().fold(f32::MIN, |y, r| y.max(r.bottom()));
    for (background, rect) in backgrounds.into_iter().zip(rects) {
        ui.painter()
            .set(background, surface(rect.with_max_y(bottom)));
    }
}

/// Headline figures: a label, a value and a line under it.
fn tiles<const N: usize>(ui: &mut egui::Ui, tiles: [(&str, String, String); N]) {
    let per_row = if ui.available_width() < NARROW { 2 } else { N };
    ui.spacing_mut().item_spacing.x = SPACING;
    for row in tiles.chunks(per_row) {
        ui.columns(per_row, |columns| {
            for (ui, (label, value, sub)) in columns.iter_mut().zip(row) {
                frame(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let muted = |text: &str| RichText::new(text).small().color(theme::text_muted());
                    ui.add(egui::Label::new(muted(label)).truncate());
                    ui.add(egui::Label::new(RichText::new(value).size(20.0).strong()).truncate());
                    // A blank keeps the tiles of a row alike.
                    let sub = if sub.is_empty() { " " } else { sub };
                    ui.add(egui::Label::new(muted(sub)).truncate());
                });
            }
        });
    }
}

/// A short list of `(name, color, size, value)`, each with its share of `total`.
fn bars(
    ui: &mut egui::Ui,
    [name, value]: [&str; 2],
    total: f64,
    rows: impl Iterator<Item = (String, Color32, f64, String)>,
) {
    let rows: Vec<_> = rows.collect();
    let most = rows
        .iter()
        .map(|r| r.2)
        .fold(0.0, f64::max)
        .max(f64::MIN_POSITIVE);
    let rows: Vec<Row> = rows
        .into_iter()
        .map(|(name, color, size, value)| Row {
            name,
            swatch: None,
            bar: vec![(color, (size / most) as f32)],
            values: vec![value, charts::share_text(size, total)],
        })
        .collect();
    let heads = [name, value, crate::i18n::t().usage.col_share];
    charts::table(ui, Some(&heads), &rows);
}

/// How much of each provider's input came from its cache; the bars are out of all of it.
fn cache_table(ui: &mut egui::Ui, v: &View) {
    let t = &crate::i18n::t().usage;
    let rows: Vec<Row> =
        v.s.providers
            .iter()
            .filter(|(_, totals)| totals.input + totals.cache_read > 0)
            .map(|(p, totals)| {
                let share = totals.cache_share();
                Row {
                    name: (v.name)(*p).into(),
                    swatch: None,
                    bar: vec![(color(*p), share.unwrap_or(0.0) as f32)],
                    values: vec![compact(totals.cache_read), percent(share)],
                }
            })
            .collect();
    let heads = [t.col_provider, t.col_cache, t.col_of_input];
    charts::table(ui, Some(&heads), &rows);
}

/// One slice per provider, in `ORDER` like the stacked columns.
fn provider_pie(
    ui: &mut egui::Ui,
    v: &View,
    size: impl Fn(&Totals) -> u64,
    text: impl Fn(u64) -> String,
) {
    let slices: Vec<Slice> = ORDER
        .iter()
        .filter_map(|p| v.s.providers.iter().find(|(used, _)| used == p))
        .map(|(p, totals)| Slice {
            name: (v.name)(*p).into(),
            color: color(*p),
            size: size(totals) as f64,
            value: text(size(totals)),
        })
        .collect();
    charts::pie(ui, &slices, theme::bg_sidebar());
}

/// The dearest models, and the rest as one slice. Models of a provider share its color, each
/// fainter than the one before.
fn cost_pie(ui: &mut egui::Ui, s: &Summary) {
    let mut models: Vec<(&str, ProviderId, f64)> = s
        .models
        .iter()
        .filter_map(|((p, model), totals)| Some((model.as_str(), *p, totals.known_cost()?)))
        .collect();
    models.sort_by(|a, b| b.2.total_cmp(&a.2));
    let rest = models.split_off(models.len().min(TOP));
    let mut seen = [0; ORDER.len()];
    let mut slices: Vec<Slice> = models
        .into_iter()
        .map(|(model, p, cost)| {
            let nth = &mut seen[slot(p)];
            let faded = color(p).gamma_multiply(1.0 - 0.18 * *nth as f32);
            *nth += 1;
            Slice {
                name: model.into(),
                color: faded,
                size: cost,
                value: usd(cost),
            }
        })
        .collect();
    let cost: f64 = rest.iter().map(|m| m.2).sum();
    slices.push(Slice {
        name: crate::i18n::t().usage.other.into(),
        color: theme::border_strong(),
        size: cost,
        value: usd(cost),
    });
    charts::pie(ui, &slices, theme::bg_sidebar());
}

fn cost_bars(ui: &mut egui::Ui, name: &str, total: f64, rows: &mut [(String, Color32, f64)]) {
    rows.sort_by(|a, b| b.2.total_cmp(&a.2));
    bars(
        ui,
        [name, crate::i18n::t().usage.col_cost],
        total,
        rows.iter()
            .take(TOP)
            .map(|(name, color, cost)| (name.clone(), *color, *cost, usd(*cost))),
    );
}

fn color(provider: ProviderId) -> Color32 {
    [
        theme::chart_blue,
        theme::chart_orange,
        theme::chart_aqua,
        theme::chart_yellow,
        theme::chart_magenta,
        theme::chart_green,
        theme::chart_violet,
    ][slot(provider)]()
}

// Text

/// Days since 1970-01-01, in local time.
fn today() -> i64 {
    chrono::Local::now()
        .date_naive()
        .signed_duration_since(NaiveDate::default())
        .num_days()
}

fn calendar(day: i64) -> NaiveDate {
    NaiveDate::default() + Days::new(u64::try_from(day).unwrap_or(0))
}

fn date(day: i64) -> String {
    let t = &crate::i18n::t().usage;
    let d = calendar(day);
    (t.date)(t.months[d.month0() as usize], d.day())
}

fn long_date(day: i64) -> String {
    let t = &crate::i18n::t().usage;
    format!("{}, {}", t.weekdays[weekday(day)], date(day))
}

fn span(bin: &summary::Bin) -> String {
    if bin.first_day == bin.last_day {
        long_date(bin.last_day)
    } else {
        format!("{} \u{2013} {}", date(bin.first_day), date(bin.last_day))
    }
}

fn compact(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1}B", n as f64 / 1e9)
    } else {
        fmt_tokens(n)
    }
}

/// `12,345`.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn usd(cost: f64) -> String {
    if cost > 0.0 && cost < 0.01 {
        return "<$0.01".into();
    }
    let cents = (cost * 100.0).round() as u64;
    format!("${}.{:02}", thousands(cents / 100), cents % 100)
}

/// A dash when no provider reported one: unknown is not zero.
fn cost_text(totals: &Totals) -> String {
    totals.known_cost().map_or("\u{2013}".into(), usd)
}

fn percent(share: Option<f64>) -> String {
    match share {
        None => "\u{2013}".into(),
        // Nearly all is not all.
        Some(s) if (0.995..1.0).contains(&s) => ">99%".into(),
        Some(s) => format!("{:.0}%", s * 100.0),
    }
}

/// The change from `before`; `None` with nothing to compare with.
fn change(now: f64, before: f64) -> Option<String> {
    (before > 0.0).then(|| {
        let pct = (now / before - 1.0) * 100.0;
        (crate::i18n::t().usage.vs_previous)(pct.round() as i64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spinner_shows_until_the_figures_arrive() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut vm = UsageVm {
            in_flight: true,
            ..Default::default()
        };
        let shows_loading = |vm: &mut UsageVm| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| show(ui, vm, &[]));
            out.textures_delta.clear();
            out.shapes.iter().any(|c| match &c.shape {
                egui::Shape::Text(t) => t.galley.text() == crate::i18n::EN.usage.loading,
                _ => false,
            })
        };
        assert!(shows_loading(&mut vm));
        // The read failed, then is tried again.
        (vm.in_flight, vm.error) = (false, Some("locked".into()));
        assert!(!shows_loading(&mut vm));
        vm.in_flight = true;
        assert!(shows_loading(&mut vm));
        // Later reads keep the figures on screen.
        vm.set_report(UsageReport::default());
        assert!(!shows_loading(&mut vm));
    }

    #[test]
    fn figures_are_readable() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(usd(0.0), "$0.00");
        assert_eq!(usd(0.004), "<$0.01");
        assert_eq!(usd(1234.5), "$1,234.50");
        assert_eq!(usd(0.999), "$1.00");
        assert_eq!(compact(1_547_000_000), "1.5B");
        assert_eq!(change(5.0, 0.0), None);
        assert_eq!(percent(Some(0.9998)), ">99%");
        assert_eq!(percent(Some(1.0)), "100%");
        assert_eq!(percent(Some(0.981)), "98%");
    }

    #[test]
    fn day_numbers_are_calendar_days() {
        assert_eq!(calendar(0), NaiveDate::default());
        assert_eq!(calendar(59).month0(), 2);
        assert_eq!(calendar(today()), chrono::Local::now().date_naive());
    }
}
