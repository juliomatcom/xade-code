//! The row under the input: CLI mark, model and effort pickers, Auto pill and stats.

use egui::class::HasClasses as _;
use egui::RichText;
use xade_core::{Effort, ModelOption, ProviderId, SessionStatus};
use xade_runtime::ManagerCmd;

use super::meters::session_stats;
use crate::app::SessionVm;
use crate::chat::conversation;
use crate::settings::theme;
use crate::ui::icons;
use crate::workspace::Env;

/// Side of the CLI mark before the model picker.
const CLI_MARK: f32 = 18.0;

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

/// The row under the input box: model and effort pickers, Auto pill, Computer Use and stats.
pub(super) fn controls(ui: &mut egui::Ui, vm: &mut SessionVm, env: &Env) {
    let t = &crate::i18n::t().chat;
    let id = vm.session.id;
    let provider = env
        .providers
        .iter()
        .find(|p| p.id() == vm.session.provider_id);
    let models = provider.map(|p| p.models()).unwrap_or_default();
    let fallback = provider.map(|p| p.effort_levels()).unwrap_or_default();
    let efforts = effort_choices(&models, &vm.session.model_id, &fallback);
    // One height for every control in the row: that of a text button or picker.
    let height =
        ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
    ui.spacing_mut().interact_size.y = height.max(ui.spacing().interact_size.y);
    ui.horizontal(|ui| {
        if let Some(tex) = conversation::cli_symbol(ui.ctx(), vm.session.provider_id) {
            ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::Vec2::splat(CLI_MARK)))
                .on_hover_text(provider.map_or(t.composer_agent, |p| p.display_name()));
        }
        let options: Vec<crate::ui::search_select::SearchOption<'_>> = models
            .iter()
            .map(|m| crate::ui::search_select::SearchOption {
                id: &m.id,
                label: &m.label,
                tooltip: model_tooltip(m),
            })
            .collect();
        let mut chosen = vm.session.model_id.clone();
        let changed = crate::ui::search_select::SearchSelect {
            id: ui.make_persistent_id(("model", id)),
            placeholder: "",
            search_hint: t.model_search_hint,
            empty_text: t.model_search_empty,
            hover_text: None,
            width: 110.0,
            max_width: Some(180.0),
            popup_width: 340.0,
            allow_custom: false,
            monospace: false,
            icon: None,
        }
        .show_options(ui, &options, &mut chosen, |ui| {
            if vm.session.provider_id == ProviderId::Local {
                ui.separator();
                if ui
                    .selectable_label(false, t.composer_manage_local)
                    .clicked()
                {
                    crate::agents::local_models::request_open(ui.ctx());
                    return true;
                }
            }
            false
        });
        if changed && vm.session.model_id != chosen {
            vm.session.model_id = chosen.clone();
            let _ = env.cmd_tx.send(ManagerCmd::SetModel {
                session_id: id,
                model_id: chosen.clone(),
            });
            let supported = effort_choices(&models, &chosen, &fallback);
            let effort = reconcile_effort(vm.session.effort, &supported);
            if effort != vm.session.effort {
                vm.session.effort = effort;
                let _ = env.cmd_tx.send(ManagerCmd::SetEffort {
                    session_id: id,
                    effort,
                });
            }
        }
        egui::ComboBox::from_id_salt(("effort", id))
            .selected_text(effort_label(vm.session.effort))
            .width(80.0)
            .show_ui(ui, |ui| {
                for e in &efforts {
                    let picked = ui
                        .selectable_label(vm.session.effort == *e, effort_label(*e))
                        .clicked();
                    if picked && vm.session.effort != *e {
                        vm.session.effort = *e;
                        let _ = env.cmd_tx.send(ManagerCmd::SetEffort {
                            session_id: id,
                            effort: *e,
                        });
                    }
                }
            })
            .response
            .on_hover_text(t.composer_thinking_tip);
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
        if checks_pill(ui, vm.session.checks_enabled).clicked() {
            let on = !vm.session.checks_enabled;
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

/// The compact labeled Checks switch shared by single and team composers.
pub(crate) fn checks_pill(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let t = &crate::i18n::t().chat;
    let (label, fill, fg) = if on {
        (t.checks_on, theme::ok_bg(), theme::ok())
    } else {
        (t.checks_off, theme::button_fill(), theme::text_muted())
    };
    let mut pill = egui::Button::new(pill_label(ui, icons::SECURE, Some(label), fg)).fill(fill);
    if on {
        pill = pill.with_class(theme::TINTED_CLASS);
    }
    let tip = if on {
        t.checks_switch_on_tip
    } else {
        t.checks_switch_off_tip
    };
    ui.add(pill).on_hover_text(tip)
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

/// Hover text for a model picker row; `None` when the provider gives no description, so egui
/// does not paint an empty tooltip box.
fn model_tooltip(m: &ModelOption) -> Option<&str> {
    let tip = m.description.trim();
    (!tip.is_empty()).then_some(tip)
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
fn reconcile_effort(current: Effort, supported: &[Effort]) -> Effort {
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

    #[test]
    fn model_tooltip_omits_blank_descriptions() {
        let model = |description: &str| ModelOption {
            id: "m".into(),
            label: "M".into(),
            description: description.into(),
            effort_levels: vec![],
        };
        assert_eq!(model_tooltip(&model("")), None);
        assert_eq!(model_tooltip(&model("   ")), None);
        assert_eq!(model_tooltip(&model("Fast model")), Some("Fast model"));
    }
}
