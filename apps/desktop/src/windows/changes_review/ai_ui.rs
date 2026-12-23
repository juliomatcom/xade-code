//! Controls the AI review shares across the view: the button that starts a run, and who gave a
//! verdict.

use egui::{RichText, Ui};
use xade_core::ProviderId;

use super::{AiJob, ChangesReviewState, Opts, ViewAction};
use crate::chat::conversation;
use crate::i18n;
use crate::settings::theme;
use crate::ui::{controls, icons};
use crate::workspace::changes_review::ai::Severity;

/// A button that starts `job`. The triage always asks which model first (a menu of providers);
/// the others run on the model this window used last, and ask once when there is none yet.
pub fn launch(
    ui: &mut Ui,
    label: impl Into<RichText>,
    job: AiJob,
    state: &ChangesReviewState,
    opts: &Opts,
) -> Option<ViewAction> {
    if opts.ai_providers.is_empty() {
        return None;
    }
    let button = egui::Button::new(label.into());
    if job != AiJob::Triage && state.ai.choice.is_some() {
        let resp = ui.add(button);
        return resp.clicked().then_some(ViewAction::RunAi(job));
    }
    let mut picked = None;
    egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
        picked =
            crate::windows::session::review_targets_menu(ui, opts.ai_providers.iter().copied());
    });
    picked.map(|provider| ViewAction::PickAi { job, provider })
}

/// What the review's AI can be asked, in a right-to-left row at the end of the source strip: the
/// run in progress with its Cancel, or the button that starts one. Narrow rows drop what does not
/// fit.
pub fn controls(ui: &mut Ui, state: &ChangesReviewState, opts: &Opts) -> Option<ViewAction> {
    /// What the progress and the triage button each need.
    const RUNNING_W: f32 = 230.0;
    const TRIAGE_W: f32 = 150.0;
    let t = &i18n::t().windows;
    if opts.ai_providers.is_empty() || state.review.as_ref().is_none_or(|r| r.files.is_empty()) {
        return None;
    }
    let room = ui.available_width();
    if let Some(p) = state.ai.triage {
        if room < RUNNING_W {
            return None;
        }
        let cancel = ui.add(controls::stop_button(t.pr_ai_cancel)).clicked();
        ui.label(
            RichText::new((t.pr_ai_progress)(p.done, p.total))
                .small()
                .color(theme::text_muted()),
        );
        crate::ui::spinner(ui, 12.0);
        return cancel.then_some(ViewAction::CancelAi);
    }
    if room < TRIAGE_W {
        return None;
    }
    let enabled = !state.ai.batch_running() && !state.loading;
    ui.add_enabled_ui(enabled, |ui| {
        launch(
            ui,
            icons::with(icons::WHATS_NEW, t.pr_ai_review),
            AiJob::Triage,
            state,
            opts,
        )
    })
    .inner
}

/// Findings shown at once.
pub const PAGE: usize = 5;

/// The heading row of a list of `total` findings: `title`, and with more than one page of them
/// the range shown and the buttons to turn the page. Returns the indices to draw under it. The
/// page lives in egui's memory under `id`.
pub fn pager(ui: &mut Ui, id: egui::Id, total: usize, title: &str) -> std::ops::Range<usize> {
    let t = &i18n::t().windows;
    let pages = total.div_ceil(PAGE).max(1);
    let mut page = ui
        .data(|d| d.get_temp::<usize>(id))
        .unwrap_or(0)
        .min(pages - 1);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .small()
                .strong()
                .color(theme::text_muted()),
        );
        if pages > 1 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let next = ui
                    .add_enabled(page + 1 < pages, egui::Button::new("\u{203a}"))
                    .on_hover_text(t.pr_page_next);
                if next.clicked() {
                    page += 1;
                }
                let (from, to) = (page * PAGE + 1, ((page + 1) * PAGE).min(total));
                ui.label(
                    RichText::new((t.pr_findings_range)(from, to, total))
                        .small()
                        .color(theme::text_muted()),
                );
                let prev = ui
                    .add_enabled(page > 0, egui::Button::new("\u{2039}"))
                    .on_hover_text(t.pr_page_prev);
                if prev.clicked() {
                    page -= 1;
                }
            });
        }
    });
    ui.data_mut(|d| d.insert_temp(id, page));
    page * PAGE..((page + 1) * PAGE).min(total)
}

/// The provider's symbol and the model, in small muted text.
pub fn reviewer(ui: &mut Ui, provider: ProviderId, model: &str, opts: &Opts) {
    let t = &crate::i18n::t().windows;
    let name = opts
        .ai_providers
        .iter()
        .find(|(p, _)| *p == provider)
        .map_or_else(|| format!("{provider:?}"), |(_, n)| (*n).to_string());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if let Some(tex) = conversation::cli_symbol(ui.ctx(), provider) {
            ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(12.0, 12.0)));
        }
        ui.add(
            egui::Label::new(RichText::new(model).small().color(theme::text_muted())).truncate(),
        )
        .on_hover_text((t.pr_ai_by)(&name));
    });
}

pub fn severity_color(severity: Severity) -> egui::Color32 {
    match severity {
        Severity::Critical => theme::danger(),
        Severity::Medium => theme::warn(),
        Severity::Minor => theme::chart_blue(),
    }
}

pub fn severity_word(severity: Severity) -> &'static str {
    let t = &crate::i18n::t().windows;
    match severity {
        Severity::Critical => t.pr_sev_critical,
        Severity::Medium => t.pr_sev_medium,
        Severity::Minor => t.pr_sev_minor,
    }
}
