//! The row under the input: the model picker, Auto pill and stats.

use egui::class::HasClasses as _;
use egui::RichText;
use xade_core::{Effort, ModelOption, ProviderId, SessionStatus};
use xade_runtime::ManagerCmd;

use super::meters::session_stats;
use super::model_picker::{Choice, ModelPicker, Pick};
use crate::app::provider_switch::{switch_blocker, switch_provider};
use crate::app::SessionVm;
use crate::settings::theme;
use crate::ui::icons;
use crate::workspace::Env;

/// Width and height of the attach button's `+`.
const PLUS_SIZE: f32 = 14.0;

/// The `+` attach button shared by single-session and multi-session composers.
pub(crate) fn attach_button(ui: &mut egui::Ui) -> bool {
    // Two thin lines in a ghost button: a "+" glyph this big is too heavy.
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(40.0, ui.spacing().interact_size.y * 4.0 / 3.0),
        egui::Sense::click(),
    );
    if ui.is_rect_visible(rect) {
        let down = resp.is_pointer_button_down_on();
        let fill = if down {
            theme::active_fill()
        } else if resp.hovered() {
            theme::bg_hover()
        } else {
            egui::Color32::TRANSPARENT
        };
        let painter = ui.painter();
        if fill != egui::Color32::TRANSPARENT {
            painter.rect_filled(rect, theme::BUTTON_RADIUS, fill);
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                theme::BUTTON_RADIUS,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let color = if resp.hovered() || down || resp.has_focus() {
            theme::text()
        } else {
            theme::text_muted()
        };
        let stroke = egui::Stroke::new(1.5, color);
        let (center, arm) = (rect.center(), PLUS_SIZE / 2.0);
        painter.hline(center.x - arm..=center.x + arm, center.y, stroke);
        painter.vline(center.x, center.y - arm..=center.y + arm, stroke);
    }
    resp.on_hover_text(crate::i18n::t().chat.composer_attach_tip)
        .clicked()
}

/// The row under the input box: model and thinking picker, Auto pill, Computer Use and stats.
pub(super) fn controls(ui: &mut egui::Ui, vm: &mut SessionVm, env: &Env) {
    let t = &crate::i18n::t().chat;
    let id = vm.session.id;
    let find = |id| env.providers.iter().find(|p| p.id() == id);
    // While it changes provider the row shows where it is going.
    let (provider_id, model_id, effort) = match &vm.switching {
        Some(s) => (s.provider, s.model_id.clone(), s.effort),
        None => (
            vm.session.provider_id,
            vm.session.model_id.clone(),
            vm.session.effort,
        ),
    };
    let provider = find(provider_id);
    let models = provider.map(|p| p.models()).unwrap_or_default();
    let fallback = provider.map(|p| p.effort_levels()).unwrap_or_default();
    let efforts = effort_choices(&models, &model_id, &fallback);
    let choices = || {
        let available = env.fork_targets.iter().filter_map(|id| find(*id));
        available
            .map(|p| Choice {
                provider: p.id(),
                name: p.display_name(),
                models: p.models(),
            })
            .collect()
    };
    // One height for every control in the row: that of a text button or picker.
    let height =
        ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
    ui.spacing_mut().interact_size.y = height.max(ui.spacing().interact_size.y);
    ui.horizontal(|ui| {
        let pick = ModelPicker {
            id: ui.make_persistent_id(("model", id)),
            provider: provider_id,
            provider_name: provider.map_or(t.composer_agent, |p| p.display_name()),
            models: &models,
            model_id: &model_id,
            effort,
            efforts: &efforts,
            // The runtime refuses a team member's model change.
            model_locked: vm.session.multi_session_id.is_some(),
            choices: &choices,
            switch_blocked: switch_blocker(vm),
            switching: vm.switching.is_some(),
            tip: t.model_picker_tip,
        }
        .show(ui);
        let chosen = matches!(pick, Some(Pick::Model(_) | Pick::Effort(_)));
        match pick {
            Some(Pick::Model(model_id)) => {
                let supported = effort_choices(&models, &model_id, &fallback);
                vm.session.model_id.clone_from(&model_id);
                let _ = env.cmd_tx.send(ManagerCmd::SetModel {
                    session_id: id,
                    model_id,
                });
                set_effort(vm, env, reconcile_effort(vm.session.effort, &supported));
            }
            Some(Pick::Effort(effort)) => set_effort(vm, env, effort),
            Some(Pick::Switch { provider, model_id }) => {
                let (models, fallback) = find(provider)
                    .map(|p| (p.models(), p.effort_levels()))
                    .unwrap_or_default();
                let supported = effort_choices(&models, &model_id, &fallback);
                let effort = reconcile_effort(vm.session.effort, &supported);
                switch_provider(vm, env.cmd_tx, provider, model_id, effort);
            }
            Some(Pick::ManageLocal) => crate::agents::local_models::request_open(ui.ctx()),
            None => {}
        }
        if chosen && vm.session.multi_session_id.is_none() {
            let s = &vm.session;
            let choice: Option<ModelChoice> = Some((s.provider_id, s.model_id.clone(), s.effort));
            ui.data_mut(|d| d.insert_temp(choice_id(), choice));
        }
        let on = vm.session.auto_mode;
        let (label, fill, fg) = if on {
            (t.composer_auto_on, theme::ok_bg(), theme::ok())
        } else {
            (
                t.composer_auto_off,
                theme::button_fill(),
                theme::text_muted(),
            )
        };
        let mut pill = egui::Button::new(pill_label(ui, icons::AUTO, Some(label), fg)).fill(fill);
        if on {
            pill = pill.with_class(theme::TINTED_CLASS);
        }
        if ui.add(pill).clicked() {
            vm.session.auto_mode = !on;
            let _ = env.cmd_tx.send(ManagerCmd::SetAutoMode {
                session_id: id,
                on: !on,
            });
        }
        if let Some(on) = checks_switch(ui, vm.session.checks_enabled) {
            vm.session.checks_enabled = on;
            let _ = env
                .cmd_tx
                .send(ManagerCmd::SetChecksEnabled { session_id: id, on });
        }
        if provider.is_some_and(|p| p.supports_computer_use())
            && vm.session.multi_session_id.is_none()
        {
            computer_pill(ui, vm);
        }
        if waits_for_next_turn(vm) {
            ui.label(
                RichText::new(t.composer_next_turn)
                    .small()
                    .color(theme::warn()),
            );
        }
        let now = std::time::Instant::now();
        let working = matches!(
            vm.status,
            SessionStatus::Starting | SessionStatus::Streaming
        );
        session_stats(
            ui,
            &vm.session.usage,
            working,
            vm.token_rate_state(now),
            vm.ttft_reading(now),
        );
    });
}

/// A CLI with the model and thinking level picked on it.
pub(crate) type ModelChoice = (ProviderId, String, Effort);

fn choice_id() -> egui::Id {
    egui::Id::unique("solo_model_choice")
}

/// The choice a solo session's message box made since the last call: new sessions follow it.
pub(crate) fn take_model_choice(ctx: &egui::Context) -> Option<ModelChoice> {
    ctx.data_mut(|d| d.remove_temp::<Option<ModelChoice>>(choice_id()))
        .flatten()
}

fn set_effort(vm: &mut SessionVm, env: &Env, effort: Effort) {
    if vm.session.effort != effort {
        vm.session.effort = effort;
        let _ = env.cmd_tx.send(ManagerCmd::SetEffort {
            session_id: vm.session.id,
            effort,
        });
    }
}

/// The checks switch shared by single and team composers: the card's shield icon, no label.
/// Returns the state it asks for when clicked.
pub(crate) fn checks_switch(ui: &mut egui::Ui, on: bool) -> Option<bool> {
    let side = ui.spacing().interact_size.y;
    let (id, rect) = ui.allocate_space(egui::Vec2::splat(side));
    let icon_size = (side * 0.62).max(16.0);
    crate::chat::checks::shield_button(ui, rect, id, on, icon_size)
}

/// Opens the Computer Use dialog; in the warning tone while the session may use the computer.
/// Collapses to the cursor icon alone at narrow widths so token stats keep their room.
fn computer_pill(ui: &mut egui::Ui, vm: &SessionVm) {
    let t = &crate::i18n::t().agents;
    let compact = ui.max_rect().width() < 560.0;
    let (label, fill, fg) = if vm.computer_on {
        (t.computer_pill_on, theme::warn_bg(), theme::warn())
    } else {
        (
            t.computer_pill_off,
            theme::button_fill(),
            theme::text_muted(),
        )
    };
    let job = pill_label(ui, icons::COMPUTER, (!compact).then_some(label), fg);
    let tip = if compact {
        format!("{label} — {}", t.computer_pill_tip)
    } else {
        t.computer_pill_tip.to_string()
    };
    let mut pill = egui::Button::new(job).fill(fill);
    if vm.computer_on {
        pill = pill.with_class(theme::TINTED_CLASS);
    }
    if ui.add(pill).on_hover_text(tip).clicked() {
        crate::agents::computer::request_open(ui.ctx(), vm.session.id);
    }
}

/// Pill text a little smaller than a button's, with a slightly larger icon, keeping the row's
/// button height.
fn pill_label(
    ui: &egui::Ui,
    icon: &str,
    label: Option<&str>,
    color: egui::Color32,
) -> egui::text::LayoutJob {
    let mut base = egui::TextStyle::Button.resolve(ui.style());
    base.size -= 1.5;
    let line_height = Some(ui.text_style_height(&egui::TextStyle::Button));
    let mut job = egui::text::LayoutJob::default();
    job.append(
        icon,
        0.0,
        egui::TextFormat {
            // At the button size, where the icon font's grid is whole pixels.
            font_id: egui::FontId::new(
                egui::TextStyle::Button.resolve(ui.style()).size,
                base.family.clone(),
            ),
            color,
            valign: egui::Align::Center,
            line_height,
            ..Default::default()
        },
    );
    if let Some(label) = label {
        job.append(
            &format!(" {label}"),
            0.0,
            egui::TextFormat {
                font_id: base,
                color,
                valign: egui::Align::Center,
                line_height,
                ..Default::default()
            },
        );
    }
    job
}

/// Whether a turn is running without a model, effort or Computer Use picked since it started.
fn waits_for_next_turn(vm: &SessionVm) -> bool {
    matches!(
        vm.status,
        SessionStatus::Streaming | SessionStatus::NeedsApproval
    ) && (vm.session.model_id != vm.sent_model
        || vm.session.effort != vm.sent_effort
        || vm.computer_waits)
}

/// `Default` plus the levels of the model with this exact id; `fallback` when the id is unknown.
pub(crate) fn effort_choices(
    models: &[ModelOption],
    model_id: &str,
    fallback: &[Effort],
) -> Vec<Effort> {
    match models.iter().find(|m| m.id == model_id) {
        Some(m) => std::iter::once(Effort::Default)
            .chain(
                m.effort_levels
                    .iter()
                    .copied()
                    .filter(|e| *e != Effort::Default),
            )
            .collect(),
        None => fallback.to_vec(),
    }
}

/// Keeps `current` when supported, else falls back to `Default`.
pub(crate) fn reconcile_effort(current: Effort, supported: &[Effort]) -> Effort {
    if supported.contains(&current) {
        current
    } else {
        Effort::Default
    }
}

pub(crate) fn effort_label(e: Effort) -> &'static str {
    let t = &crate::i18n::t().chat;
    match e {
        Effort::Default => t.effort_default,
        Effort::Low => t.effort_low,
        Effort::Medium => t.effort_medium,
        Effort::High => t.effort_high,
        Effort::XHigh => t.effort_xhigh,
        Effort::Max => t.effort_max,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use xade_core::Delivery;

    #[test]
    fn effort_follows_the_model() {
        let models = [ModelOption {
            id: "m-1".into(),
            label: "M 1".into(),
            description: String::new(),
            effort_levels: vec![Effort::Low, Effort::High],
        }];
        let all = [Effort::Default, Effort::Low, Effort::Medium];
        assert_eq!(
            effort_choices(&models, "m-1", &all),
            [Effort::Default, Effort::Low, Effort::High]
        );
        assert_eq!(effort_choices(&models, "old-alias", &all), all);
        let supported = effort_choices(&models, "m-1", &all);
        assert_eq!(reconcile_effort(Effort::High, &supported), Effort::High);
        assert_eq!(reconcile_effort(Effort::Max, &supported), Effort::Default);
    }

    #[test]
    fn next_turn_note_needs_a_running_turn_on_another_selection() {
        let mut v = crate::chat::composer::test_support::vm(String::new());
        v.session.effort = Effort::High;
        assert!(!waits_for_next_turn(&v), "idle: the next message takes it");
        crate::app::push_user_message(&mut v, "go".into(), None);
        v.status = SessionStatus::Streaming;
        assert!(
            !waits_for_next_turn(&v),
            "the turn runs with this selection"
        );
        v.session.effort = Effort::Low;
        assert!(waits_for_next_turn(&v));
        crate::app::push_user_message(&mut v, "and".into(), Some(Delivery::Steered));
        assert!(
            waits_for_next_turn(&v),
            "steering keeps the turn's selection"
        );
        v.session.effort = Effort::High;
        assert!(!waits_for_next_turn(&v), "changed back");
        v.session.model_id = "other".into();
        v.status = SessionStatus::NeedsApproval;
        assert!(waits_for_next_turn(&v));
        v.status = SessionStatus::Idle;
        assert!(!waits_for_next_turn(&v), "the turn ended");
        v.session.model_id = v.sent_model.clone();
        v.computer_waits = true;
        v.status = SessionStatus::Streaming;
        assert!(waits_for_next_turn(&v), "Computer Use was just enabled");
    }
}
