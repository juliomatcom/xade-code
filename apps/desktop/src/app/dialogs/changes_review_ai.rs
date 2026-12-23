//! The dialog that asks which model and thinking effort a Changes Review AI review runs on. It
//! shares its pickers and its `review_prefs.json` choice with the diff review dialog.

use egui::RichText;
use xade_core::{Effort, ProviderId};

use crate::app::dialogs::review::{initial_choice, pickers};
use crate::app::App;
use crate::chat::conversation;
use crate::settings::theme;
use crate::windows::changes_review::{AiChoice, AiJob};
use crate::windows::changes_review_window::ChangesReviewId;

/// The open dialog: `job` by `provider`, with the choice made so far.
pub struct PrAiModal {
    /// The window that asked.
    pub window: ChangesReviewId,
    pub job: AiJob,
    pub provider: ProviderId,
    pub model_id: String,
    pub effort: Effort,
}

impl App {
    /// Opens the dialog for `job` by `provider`, on the choice saved for reviews.
    pub fn open_pr_ai_modal(&mut self, window: ChangesReviewId, job: AiJob, provider: ProviderId) {
        let Some(p) = self.provider(provider) else {
            return;
        };
        let (model_id, effort) = initial_choice(
            &p.models(),
            &p.effort_levels(),
            p.default_model(),
            self.review_prefs.get(&provider),
        );
        self.pr_ai_modal = Some(PrAiModal {
            window,
            job,
            provider,
            model_id,
            effort,
        });
    }
}

/// Draws the dialog when open. Run starts the review and saves the choice; Cancel, Esc or a click
/// outside drops it. It also goes when the window closed or has nothing to review.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(modal) = app.pr_ai_modal.as_ref() else {
        return;
    };
    let (window, job, provider) = (modal.window, modal.job.clone(), modal.provider);
    let t = &crate::i18n::t().windows;
    let line = app
        .changes_review_windows
        .get(&window)
        .and_then(|w| w.review.review.as_ref())
        .map(|r| match &job {
            AiJob::Triage => (t.pr_ai_dialog_triage)(
                r.files.len(),
                crate::workspace::changes_review::ai::triage_batches(r).len(),
            ),
            AiJob::File(path) => (t.pr_ai_dialog_file)(path),
        });
    let (Some(line), Some(p)) = (line, app.provider(provider).cloned()) else {
        app.pr_ai_modal = None;
        return;
    };
    let (models, fallback, name) = (p.models(), p.effort_levels(), p.display_name());
    let Some(modal) = app.pr_ai_modal.as_mut() else {
        return;
    };
    let (mut run, mut cancel) = (false, false);
    let resp = crate::ui::modal(ctx, egui::Id::unique("pr_ai_modal")).show(ctx, |ui| {
        ui.set_min_width(520.0);
        ui.horizontal(|ui| {
            if let Some(tex) = conversation::cli_symbol(ui.ctx(), provider) {
                ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(18.0, 18.0)));
            }
            ui.label(theme::title((t.pr_ai_dialog_title)(name), 18.0));
        });
        ui.add_space(6.0);
        ui.label(RichText::new(line).color(theme::text_muted()));
        ui.add_space(10.0);
        pickers(
            ui,
            &models,
            &fallback,
            &mut modal.model_id,
            &mut modal.effort,
        );
        ui.add_space(12.0);
        crate::ui::modal_actions(ui, |ui| {
            run = ui
                .add(
                    egui::Button::new(RichText::new(t.pr_ai_dialog_run).color(theme::bg_app()))
                        .fill(theme::accent()),
                )
                .clicked();
            cancel = ui.button(crate::i18n::t().app.dialog_cancel).clicked();
        });
    });
    // Enter runs, unless a picker is open.
    let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter)) && !egui::Popup::is_any_open(ctx);
    if run || enter {
        let (model_id, effort) = (modal.model_id.clone(), modal.effort);
        app.pr_ai_modal = None;
        app.run_pr_ai(
            window,
            job,
            AiChoice {
                provider,
                model_id: model_id.clone(),
                effort,
            },
        );
        app.remember_review_choice(provider, model_id, effort);
    } else if cancel || resp.should_close() {
        app.pr_ai_modal = None;
    }
}
