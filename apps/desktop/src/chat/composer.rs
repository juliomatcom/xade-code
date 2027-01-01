//! Prompt input, send/stop, model and thinking picker, Auto toggle and the context and usage meters.

mod controls;
mod mention_popup;
pub(crate) mod meters;
mod model_picker;
mod notes;
mod paste;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod typing_tests;
pub(crate) mod voice;

use controls::{attach_button, controls};
pub(crate) use controls::{
    checks_switch, effort_choices, effort_label, reconcile_effort, take_model_choice, ModelChoice,
};
pub use mention_popup::{append_mentions, insert_mentions};
pub(crate) use mention_popup::{
    show_for as mention_popup_show_for, start_for as mention_popup_start_for,
};
pub(crate) use meters::{breakdown, fmt_tokens, session_stats};
pub(crate) use model_picker::{Choice, ModelPicker, Pick};
pub(crate) use notes::note_frame;
pub use notes::set_attach_note;
pub(crate) use notes::show_attach_note;
pub(crate) use paste::{clipboard_files, take_pasted_files, take_pasted_image};

use egui::RichText;
use xade_core::{Delivery, SessionStatus};
use xade_runtime::ManagerCmd;

use crate::agents::memory::card;
use crate::agents::memory::{self, SharedMemory};
use crate::app::{push_user_message, SessionVm};
use crate::chat::conversation::is_diff_review;
use crate::settings::config::SendMode;
use crate::settings::keymap::{self, Action};
use crate::settings::theme;
use crate::ui::icons;
use crate::workspace::{Env, WindowKind};
use mention_popup::{mention_popup_show, mention_popup_start};
use notes::{handoff_note, running_subagents, send_note, settings_note, subagent_badge};

/// The input grows with its text between these row counts, then scrolls.
const INPUT_MIN_ROWS: usize = 2;
const INPUT_MAX_ROWS: usize = 10;
/// Side of the (square) send button, and height of Stop.
pub(crate) const BUTTON_SIZE: f32 = 32.0;
/// Height of the Send arrow.
const SEND_ARROW: f32 = 14.0;
/// Space left and right of a button's label; tighter than other buttons, to stay this small.
const BUTTON_PADDING: f32 = 6.0;
/// Side of the square on a Stop button, and the gap between it and the label.
const STOP_SQUARE: f32 = 12.0;
const STOP_GAP: f32 = 8.0;
/// Space left and right of the row under the input box: the box's side padding plus its border,
/// so the row starts where the text in the box does.
const CONTROLS_INSET: i8 = crate::ui::controls::MESSAGE_BOX_PAD_X + 1;
/// Space between the input box and the row under it, on top of the item gap.
const CONTROLS_GAP: i8 = 4;

/// What the composer asks of the app after drawing.
#[derive(Default)]
pub struct ComposerOut {
    /// The attach button was clicked.
    pub attach: bool,
    /// Where the message box was drawn.
    pub input_box: Option<egui::Rect>,
    /// The `#` popup is open and needs the folder's file list.
    pub index: bool,
    /// An image pasted from the clipboard, still to be encoded and saved.
    pub pasted_image: Option<std::sync::Arc<egui::ColorImage>>,
    /// `/config [request]` was sent: the request (None when bare) and the session's fallback.
    pub config_command: Option<crate::settings::ai::ConfigCommand>,
}

pub fn show(ui: &mut egui::Ui, vm: &mut SessionVm, env: &Env) -> ComposerOut {
    let t = &crate::i18n::t().chat;
    let mut out = ComposerOut::default();
    vm.transcript.sync(&vm.messages);
    let id = vm.session.id;
    let idle = vm.status == SessionStatus::Idle;
    let streaming = vm.status == SessionStatus::Streaming;
    // A prompt waiting for its snapshot, or a rewind under way, holds later messages back.
    let running = streaming
        || vm.status == SessionStatus::NeedsApproval
        || vm.rewind.sending
        || vm.rewind.busy;

    // Voice input: this window's recording row, if any (the hub is the app's).
    let owner = WindowKind::Session(id);
    let voice = voice::slot(ui.ctx(), owner);
    voice::take_escape(ui, &voice);

    // `Some(other)`: send requested, `other` = the opposite of the setting while running.
    let mut send: Option<bool> = None;
    let input_id = ui.scope_id().with("composer_input");
    let focused = ui.memory(|m| m.has_focus(input_id));
    // Pasting copied files or an image attaches them, like the attach button.
    if focused {
        if let Some(files) = ui.input_mut(|i| take_pasted_files(&mut i.events, clipboard_files)) {
            insert_mentions(vm, &files);
        }
        out.pasted_image = ui.input_mut(|i| take_pasted_image(&mut i.events));
    }
    let attaching = vm.attaching > 0 || out.pasted_image.is_some();
    // Mention popup runs before `take_send` so plain Enter accepts a match when `send_on_enter` is on.
    let popup = mention_popup_start(ui, vm, input_id, focused, &mut out);
    let pressed = if focused {
        ui.input_mut(|i| keymap::take_send(i, env.send_on_enter))
    } else {
        None
    };
    let hotkey_other = pressed == Some(Action::SendOther);
    let hotkey = pressed == Some(Action::Send);
    show_attach_note(ui, &mut vm.attach_note);
    card::notice(ui, WindowKind::Session(id));
    let agents = running_subagents(vm);
    if agents == 0 {
        vm.view_subagents = false;
    } else if subagent_badge(ui, agents, vm.view_subagents) {
        vm.view_subagents = !vm.view_subagents;
    }
    cost_notes(ui, vm, env);
    if let Some(text) = queued_rows(ui, vm, streaming) {
        vm.scroll_to_end = true;
        send_now(vm, env, text, Some(Delivery::Steered));
    }
    let break_all = env.break_all;
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        let mut job = egui::text::LayoutJob::simple(
            buf.as_str().to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
            wrap,
        );
        job.wrap.break_anywhere = break_all;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let review_stop = vm.review_running.filter(|_| !vm.review_cancelling);
    let mut attach = false;
    let input_box = crate::ui::controls::message_box(focused).show(ui, |ui| {
        ui.vertical(|ui| {
            let w = ui.available_width();
            // A pasted wall of text scrolls inside the box instead of growing the panel.
            let max_h = INPUT_MAX_ROWS as f32 * ui.text_style_height(&egui::TextStyle::Body);
            if voice.active() {
                // The input is the recording's: no text while the microphone is in use.
                let h = INPUT_MIN_ROWS as f32 * ui.text_style_height(&egui::TextStyle::Body);
                voice::panel(ui, egui::vec2(w, h), &voice);
            } else {
                ui.allocate_ui(egui::vec2(w, max_h), |ui| {
                    let scrolled = egui::ScrollArea::vertical()
                        .id_salt("composer_scroll")
                        .animated(false)
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let resp = ui.add(
                                egui::TextEdit::multiline(&mut vm.input)
                                    .id(input_id)
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(INPUT_MIN_ROWS)
                                    .layouter(&mut layouter)
                                    .hint_text(if streaming {
                                        (t.composer_placeholder_streaming)(
                                            &keymap::running_send_hint(
                                                env.send_on_enter,
                                                env.send_mode,
                                            ),
                                        )
                                    } else if running {
                                        (t.composer_placeholder_queue)(&keymap::send_hint_key(
                                            env.send_on_enter,
                                        ))
                                    } else {
                                        (t.composer_placeholder_send)(&keymap::send_hint_key(
                                            env.send_on_enter,
                                        ))
                                    }),
                            );
                            if vm.focus_input && !env.focused {
                                vm.focus_input = false;
                            } else if vm.focus_input && !ui.input(|i| i.pointer.primary_down()) {
                                vm.focus_input = false;
                                if vm.renaming.is_none()
                                    && !crate::ui::selection_menu::ends_text_selection(ui.ctx())
                                {
                                    let ctx = ui.ctx();
                                    let mut state = egui::TextEdit::load_state(ctx, input_id)
                                        .unwrap_or_default();
                                    let end = egui::text::CCursor::new(vm.input.chars().count());
                                    state
                                        .cursor
                                        .set_char_range(Some(egui::text::CCursorRange::one(end)));
                                    state.store(ctx, input_id);
                                    resp.request_focus();
                                }
                            }
                            resp.changed()
                        });
                    settle_input(ui, input_id, &scrolled, scrolled.inner);
                });
            }
            action_row(ui, &mut attach, |ui| {
                if voice.active() {
                    voice::active_buttons(ui, &voice);
                    return;
                }
                if streaming && stop_button(ui, "", t.composer_stop).clicked() {
                    vm.queued.clear();
                    let _ = env.cmd_tx.send(ManagerCmd::Interrupt { session_id: id });
                }
                if let Some(reviewer) = review_stop {
                    let fallback = crate::i18n::t().windows.session_agent_fallback;
                    let name = env
                        .providers
                        .iter()
                        .find(|p| p.id() == reviewer)
                        .map_or(fallback, |p| p.display_name());
                    let tip = (t.composer_stop_review)(name);
                    if review_stop_button(ui, &tip).clicked() {
                        vm.review_cancelling = true;
                        let _ = env
                            .cmd_tx
                            .send(ManagerCmd::CancelReviewDiff { session_id: id });
                    }
                }
                let can_send = (idle || running) && !vm.input.trim().is_empty() && !attaching;
                // An empty input offers the microphone where Send would be: dictation only
                // writes in the box, so it belongs wherever typing does, a turn under way
                // included — there Send would be disabled anyway and the next message queues
                // or steers.
                let mic = voice.installed && vm.input.trim().is_empty();
                if mic {
                    if voice::mic_button(ui, !voice.blocked && !attaching).clicked() {
                        voice::request(ui.ctx(), voice::Request::Start(owner));
                    }
                    if voice.retry && voice::retry_button(ui).clicked() {
                        voice::request(ui.ctx(), voice::Request::Retry(owner));
                    }
                    return;
                }
                let mut resp = send_button(ui, can_send);
                if streaming {
                    let other = keymap::send_other_hint_key(env.send_on_enter);
                    resp = resp.on_hover_text(match env.send_mode {
                        SendMode::Queue => (t.composer_tip_queue_or_steer)(&other),
                        SendMode::Steer => (t.composer_tip_steer_or_queue)(&other),
                    });
                } else if running {
                    resp = resp.on_hover_text(t.composer_tip_queue);
                }
                if resp.clicked() {
                    send = Some(false);
                }
                if can_send {
                    if hotkey {
                        send = Some(false);
                    } else if hotkey_other {
                        send = Some(true);
                    }
                }
                if voice.retry && voice::retry_button(ui).clicked() {
                    voice::request(ui.ctx(), voice::Request::Retry(owner));
                }
            });
        });
    });
    crate::ui::effects::mark(
        ui,
        crate::ui::effects::Kind::MessageBox,
        input_box.response.rect,
        crate::settings::theme::MESSAGE_BOX_RADIUS,
        focused,
    );
    out.attach = attach;
    if attaching {
        crate::ui::controls::paint_message_box_skeleton(ui, input_box.response.rect, &vm.input);
    }
    mention_popup_show(ui, vm, input_id, input_box.response.rect, popup);
    // `/config [request]` opens the AI Settings panel; never queued, even while running.
    if send.is_some() {
        if let Some(request) = crate::settings::ai::parse_config_slash_cmd(&vm.input) {
            send = None;
            out.config_command = Some(crate::settings::ai::ConfigCommand {
                request: (!request.trim().is_empty()).then(|| request.trim().to_string()),
                fallback: Some((
                    vm.session.provider_id,
                    vm.session.model_id.clone(),
                    vm.session.effort,
                )),
            });
            vm.input.clear();
            vm.attach_note = None;
        }
    }
    // `/remember` and `/forget` are Xade Code's own: no turn, no message, no queue.
    if send.is_some() && memory::is_command(ui.ctx(), &vm.input) {
        send = None;
        let _ = env.cmd_tx.send(ManagerCmd::Send {
            message_id: None,
            session_id: id,
            text: std::mem::take(&mut vm.input),
            delivery: None,
            context: None,
        });
    }
    if let Some(other) = send {
        voice::request(ui.ctx(), voice::Request::Forget(owner));
        if let Some(memory) = SharedMemory::active(ui.ctx()) {
            memory.lock().clear_notice(WindowKind::Session(id));
        }
        vm.scroll_to_end = true;
        let text = std::mem::take(&mut vm.input);
        let mode = if other {
            env.send_mode.other()
        } else {
            env.send_mode
        };
        // Steering needs a turn that is reading; while waiting for approval, queue.
        if running && !(mode == SendMode::Steer && streaming) {
            vm.queued.push_back(text);
        } else {
            let delivery = running.then_some(Delivery::Steered);
            send_now(vm, env, text, delivery);
        }
    }

    out.input_box = Some(input_box.response.rect);
    let box_width = input_box.response.rect.width();
    controls_row(ui, box_width, |ui| controls(ui, vm, env));
    out
}

/// A row added to the input grows its panel and scrolls the box to the cursor, which the panel
/// and the scroll area only apply on the next frame: the box would show one stale frame, the
/// first line jumping. Typing that changed the box's height or scroll position lays the frame
/// out again before it is shown.
pub(crate) fn settle_input(
    ui: &egui::Ui,
    id: egui::Id,
    scrolled: &egui::scroll_area::ScrollAreaOutput<bool>,
    typed: bool,
) {
    let now = (scrolled.content_size.y, scrolled.state.clamped_offset().y);
    let key = id.with("settled");
    let before = ui.data_mut(|d| d.get_temp::<(f32, f32)>(key));
    ui.data_mut(|d| d.insert_temp(key, now));
    let Some(before) = before else {
        return;
    };
    let grew = (now.0 - before.0).abs() > 0.5;
    let scrolled_to_cursor = typed && (now.1 - before.1).abs() > 0.5;
    if grew || scrolled_to_cursor {
        ui.ctx().request_discard("the message box changed size");
    }
}

/// The button that sends what the input holds: an up arrow.
pub(crate) fn send_button(ui: &mut egui::Ui, enabled: bool) -> egui::Response {
    let button = crate::ui::controls::primary_button("").min_size(egui::Vec2::splat(BUTTON_SIZE));
    let resp = ui.add_enabled(enabled, button);
    // Opaque even when disabled: the button's own fill is what fades, and see-through strokes
    // show a dot where they overlap.
    let stroke = egui::Stroke::new(2.0, theme::on_accent());
    let center = resp.rect.center();
    crate::ui::scroll_nav::paint_arrow(ui.painter(), center, true, SEND_ARROW, stroke);
    let name = crate::i18n::t().chat.composer_send;
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    resp
}

/// The button that stops what runs: a square, then `label` unless empty. `tip` is its hover text
/// and accessible name. The square is drawn here: the icon font's sits left of center.
pub(crate) fn stop_button(ui: &mut egui::Ui, label: &str, tip: &str) -> egui::Response {
    let size = egui::vec2(stop_width(ui, label), BUTTON_SIZE);
    let resp = ui.add(crate::ui::controls::stop_button("").min_size(size));
    let text = stop_label(ui, label);
    let center = resp.rect.center();
    let mut square = egui::Rect::from_center_size(center, egui::Vec2::splat(STOP_SQUARE));
    if !label.is_empty() {
        square = square.translate(egui::vec2(-(text.size().x + STOP_GAP) / 2.0, 0.0));
        let at = egui::pos2(square.right() + STOP_GAP, center.y - text.size().y / 2.0);
        ui.painter().galley(at, text, theme::danger());
    }
    ui.painter().rect_filled(square, 0.0, theme::danger());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp.on_hover_text(tip)
}

/// Like `stop_button`, in `warn`, to cancel a running guest diff review inline in the composer.
fn review_stop_button(ui: &mut egui::Ui, tip: &str) -> egui::Response {
    let size = egui::vec2(BUTTON_SIZE, BUTTON_SIZE);
    let resp = ui.add(crate::ui::controls::warn_stop_button("").min_size(size));
    let square = egui::Rect::from_center_size(resp.rect.center(), egui::Vec2::splat(STOP_SQUARE));
    ui.painter().rect_filled(square, 0.0, theme::warn());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp.on_hover_text(tip)
}

fn stop_label(ui: &egui::Ui, label: &str) -> std::sync::Arc<egui::Galley> {
    let font = egui::TextStyle::Button.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(label.to_owned(), font, theme::danger())
}

fn stop_width(ui: &egui::Ui, label: &str) -> f32 {
    if label.is_empty() {
        return BUTTON_SIZE;
    }
    // As much room at the sides as around the square alone.
    let side = (BUTTON_SIZE - STOP_SQUARE) / 2.0;
    (2.0 * side + STOP_SQUARE + STOP_GAP + stop_label(ui, label).size().x).ceil()
}

/// The bottom row inside the message box: the attach button on the left, and `add`'s buttons
/// right-aligned on the right.
pub(crate) fn action_row(ui: &mut egui::Ui, attach: &mut bool, add: impl FnOnce(&mut egui::Ui)) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        egui::vec2(width, BUTTON_SIZE),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            if attach_button(ui) {
                *attach = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().button_padding = egui::vec2(BUTTON_PADDING, 0.0);
                add(ui);
            });
        },
    );
}

/// Warns above the input when the next message costs more than its text: the provider changed and
/// gets the conversation, or the whole context goes out again at full price because the model or
/// effort changed or the prompt cache of an idle session expired.
pub(crate) fn cost_notes(ui: &mut egui::Ui, vm: &SessionVm, env: &Env) {
    if matches!(vm.status, SessionStatus::Idle | SessionStatus::Error(_)) {
        if let Some(text) = handoff_note(vm, env) {
            note_frame(ui, &text);
        }
    }
    if let Some(text) = settings_note(vm, env) {
        note_frame(ui, &text);
    }
    if vm.status != SessionStatus::Idle {
        return;
    }
    if let Some(text) = send_note(
        vm.session.usage.context_tokens_used,
        last_activity(vm),
        time::OffsetDateTime::now_utc(),
    ) {
        note_frame(ui, &text);
    }
}

/// The row under the input box, inset like the box's own content rather than reaching the panel
/// edge, and `CONTROLS_GAP` below the box: the same in single and multi-session windows.
pub(crate) fn controls_row<R>(
    ui: &mut egui::Ui,
    box_width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::new()
        .inner_margin(egui::Margin {
            top: CONTROLS_GAP,
            ..egui::Margin::symmetric(CONTROLS_INSET, 0)
        })
        .show(ui, |ui| {
            ui.set_max_width(box_width - 2.0 * f32::from(CONTROLS_INSET));
            add(ui)
        })
        .inner
}

/// Shows the user's message and hands it to the session.
pub fn send_now(vm: &mut SessionVm, env_cmd: &Env, text: String, delivery: Option<Delivery>) {
    let message_id = push_user_message(vm, text.clone(), delivery);
    vm.error = None;
    vm.attach_note = None;
    let cmd = ManagerCmd::Send {
        message_id: Some(message_id),
        session_id: vm.session.id,
        text,
        delivery,
        context: env_cmd.ide_context.map(str::to_owned),
    };
    match env_cmd.presnap {
        // A message that starts a turn waits for the working tree's snapshot.
        Some(pre) if delivery.is_none() => {
            crate::app::send_after_snapshot(pre, env_cmd.cmd_tx, vm, cmd);
        }
        _ => {
            let _ = env_cmd.cmd_tx.send(cmd);
        }
    }
}

/// When the prompt cache was last written: the latest of the Claude transcript's mtime (only
/// Claude has one), the session's stored timestamp, and the newest message. Without the message
/// time, providers lacking a transcript read as expired an hour after the session opened. Reads
/// `vm.transcript`, synced by the caller.
fn last_activity(vm: &SessionVm) -> time::OffsetDateTime {
    if vm.handoff.is_some_and(|h| h.resumed) {
        // Back to a provider that has sat out the messages since its own last one.
        let own = vm
            .messages
            .iter()
            .filter(|m| m.provider_id == Some(vm.session.provider_id) && !is_diff_review(m));
        return own
            .map(|m| m.created_at)
            .max()
            .unwrap_or(vm.session.updated_at);
    }
    let mtime = vm.sync.transcript.mtime.map(time::OffsetDateTime::from);
    let newest = vm.transcript.newest();
    [mtime, newest]
        .into_iter()
        .flatten()
        .fold(vm.session.updated_at, std::cmp::max)
}

/// The queued messages, above the input: one row each, with Steer and cancel. Returns the message
/// whose Steer was clicked, taken off the queue; `can_steer` is whether the turn is reading.
fn queued_rows(ui: &mut egui::Ui, vm: &mut SessionVm, can_steer: bool) -> Option<String> {
    if vm.queued.is_empty() {
        return None;
    }
    let t = &crate::i18n::t().chat;
    let mut steer = None;
    let mut cancel = None;
    egui::Frame::new()
        .fill(theme::glass(theme::bg_terminal()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(t.composer_queued)
                    .small()
                    .color(theme::text_muted()),
            );
            for (i, text) in vm.queued.iter().enumerate() {
                ui.horizontal(|ui| {
                    // The buttons first, from the right, so the message gets the room left.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let close = ui.add(crate::ui::controls::icon_button(ui, icons::CLOSE));
                        crate::ui::controls::paint_button_glyph(ui, &close, icons::CLOSE);
                        close.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                t.composer_cancel_queued,
                            )
                        });
                        if close.on_hover_text(t.composer_cancel_queued).clicked() {
                            cancel = Some(i);
                        }
                        let button = crate::ui::controls::pill_button(t.composer_steer);
                        if ui
                            .add_enabled(can_steer, button)
                            .on_hover_text(t.composer_steer_tip)
                            .on_disabled_hover_text(t.composer_steer_waiting)
                            .clicked()
                        {
                            steer = Some(i);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let line = text.lines().next().unwrap_or_default();
                            ui.add(egui::Label::new(line).truncate());
                        });
                    });
                });
            }
        });
    ui.add_space(6.0);
    if let Some(i) = cancel {
        vm.queued.remove(i);
    }
    steer.and_then(|i| vm.queued.remove(i))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::chat::composer::test_support::{box_rect, render, vm};

    /// One frame of the composer with the input focused and plain Enter pressed (send on
    /// Enter): the shapes it drew and whether a `Send` command went out.
    fn enter_frame(attaching: usize) -> (usize, bool) {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let env = Env {
            presnap: None,
            member_checks: None,
            workspace_last_edit: None,
            app_started_at: time::OffsetDateTime::UNIX_EPOCH,
            checks_loading: false,
            bridge: &crate::app::Bridge::for_test(),
            take_local_prints: false,
            cmd_tx: &tx,
            providers: &[],
            fork_targets: &[],
            send_mode: crate::settings::config::SendMode::Queue,
            send_on_enter: true,
            break_all: true,
            ide_context: None,
            focused: true,
            media: &Default::default(),
        };
        let mut v = vm("hello".into());
        v.attaching = attaching;
        let screen = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(700.0, 900.0),
        ));
        let mut shapes = 0;
        for frame in 0..4 {
            let mut raw = egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            };
            if frame == 3 {
                raw.events.push(egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let full = ctx.run_ui(raw, |ui| {
                ui.scope(|ui| {
                    let id = ui.scope_id().with("composer_input");
                    ui.memory_mut(|m| m.request_focus(id));
                    show(ui, &mut v, &env);
                });
            });
            shapes = full.shapes.len();
            full.drop_without_applying_deltas();
        }
        let sent =
            std::iter::from_fn(|| rx.try_recv().ok()).any(|c| matches!(c, ManagerCmd::Send { .. }));
        (shapes, sent)
    }

    #[test]
    fn an_image_being_attached_shows_a_skeleton_and_holds_send() {
        let (idle_shapes, idle_sent) = enter_frame(0);
        assert!(idle_sent, "Enter sends when nothing is attaching");
        let (busy_shapes, busy_sent) = enter_frame(1);
        assert!(!busy_sent, "Send waits for the image");
        assert!(busy_shapes > idle_shapes, "{busy_shapes} vs {idle_shapes}");
    }

    #[test]
    fn sending_clears_the_note() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let env = Env {
            presnap: None,
            member_checks: None,
            workspace_last_edit: None,
            app_started_at: time::OffsetDateTime::UNIX_EPOCH,
            checks_loading: false,
            bridge: &crate::app::Bridge::for_test(),
            take_local_prints: false,
            cmd_tx: &tx,
            providers: &[],
            fork_targets: &[],
            send_mode: crate::settings::config::SendMode::Queue,
            send_on_enter: false,
            break_all: true,
            ide_context: None,
            focused: false,
            media: &Default::default(),
        };
        let mut v = vm("hi".into());
        set_attach_note(&mut v, "x".into());
        send_now(&mut v, &env, "hi".into(), None);
        assert!(v.attach_note.is_none());
    }

    #[test]
    fn last_activity_follows_the_newest_message_without_a_transcript() {
        let mut v = vm(String::new());
        v.sync.transcript.mtime = None;
        v.session.updated_at = time::OffsetDateTime::now_utc() - time::Duration::hours(3);
        let m = crate::app::new_message(&v, xade_core::Role::Assistant, "ok".into(), None);
        let at = m.created_at;
        v.messages.push(m);
        v.transcript.sync(&v.messages);
        assert_eq!(last_activity(&v), at);
    }

    #[test]
    fn a_provider_gone_back_to_was_last_active_when_it_last_wrote() {
        let mut v = vm(String::new());
        let mut own = crate::app::new_message(&v, xade_core::Role::Assistant, "ok".into(), None);
        own.provider_id = Some(v.session.provider_id);
        own.created_at -= time::Duration::hours(3);
        let at = own.created_at;
        let mut other = crate::app::new_message(&v, xade_core::Role::Assistant, "hi".into(), None);
        other.provider_id = Some(xade_core::ProviderId::Codex);
        v.messages = vec![own, other];
        v.transcript.sync(&v.messages);
        assert_ne!(last_activity(&v), at);
        v.handoff = Some(xade_runtime::HandoffNote {
            resumed: true,
            messages: 1,
            bytes: 2,
        });
        assert_eq!(last_activity(&v), at);
    }

    #[test]
    fn a_pasted_wall_of_text_stays_inside_a_capped_input() {
        let wall = (0..500)
            .map(|i| format!("{i} line of a pasted log"))
            .collect::<Vec<_>>()
            .join("\n");
        let one = render("hi".into());
        let many = render(wall);
        // Two input rows, the buttons beside them, controls and meters.
        assert!(
            one.height() < 160.0,
            "composer is too tall at rest: {one:?}"
        );
        assert!(
            many.height() > one.height(),
            "input still grows: {one:?} {many:?}"
        );
        // Cap plus the controls row, the meters row and the frame margins.
        assert!(
            many.height() <= one.height() + 8.0 * 20.0,
            "uncapped: {one:?} {many:?}"
        );
        assert!(many.width() <= 700.0);
    }

    #[test]
    fn the_message_box_fills_the_row_whatever_buttons_it_holds() {
        use xade_core::SessionStatus;
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut metrics = (0.0, 0.0);
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            metrics = (
                ui.text_style_height(&egui::TextStyle::Body),
                ui.spacing().item_spacing.y,
            );
        });
        out.drop_without_applying_deltas();
        let expected = 2.0 * metrics.0 + metrics.1 + BUTTON_SIZE;
        for status in [
            SessionStatus::Idle,
            SessionStatus::Streaming,
            SessionStatus::NeedsApproval,
        ] {
            let rect = box_rect(status.clone());
            assert!(
                rect.left().abs() < 1.0 && (rect.right() - 700.0).abs() < 1.0,
                "{status:?}: {rect:?}"
            );
            // Its height is its own: the input rows plus the action row inside the margins.
            let inside = rect.height()
                - crate::ui::controls::message_box(false)
                    .total_margin()
                    .sum()
                    .y;
            assert!(
                (inside - expected).abs() < 0.5,
                "{status:?}: inside={inside} expected={expected} rect={rect:?}"
            );
        }
    }

    #[test]
    fn the_labels_of_the_side_buttons_are_vertically_centered() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        for _ in 0..2 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut attach = false;
                let mut rects = None;
                action_row(ui, &mut attach, |ui| {
                    let from = crate::workspace::find::next_shape(ui);
                    let button = stop_button(ui, "All", "Stop all");
                    let label = ui.ctx().graphics(|g| {
                        let list = g.get(ui.layer_id()).into_iter();
                        list.flat_map(|l| l.all_entries().skip(from))
                            .find_map(|c| match &c.shape {
                                egui::Shape::Text(t) if t.galley.text() == "All" => {
                                    Some(t.visual_bounding_rect())
                                }
                                _ => None,
                            })
                    });
                    rects = label.map(|l| (button.rect, l));
                });
                let (button, label) = rects.expect("a labelled button");
                assert!(
                    (button.center().y - label.center().y).abs() < 3.0,
                    "{button:?} {label:?}"
                );
                // Clear of the border, with the square before it.
                assert!(button.right() - label.right() > 7.0, "{button:?} {label:?}");
                assert!(label.left() - button.left() > 25.0, "{button:?} {label:?}");
            })
            .drop_without_applying_deltas();
        }
    }

    #[test]
    fn the_action_buttons_are_small_and_sit_in_the_bottom_right_corner() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        for input_h in [20.0_f32, 60.0, 200.0] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 400.0),
                )),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                let mut attach = false;
                let mut rects = None;
                let mut inner_rect = egui::Rect::NOTHING;
                crate::ui::controls::message_box(false).show(ui, |ui| {
                    let vertical = ui.vertical(|ui| {
                        ui.allocate_space(egui::vec2(ui.available_width(), input_h));
                        action_row(ui, &mut attach, |ui| {
                            let stop = stop_button(ui, "", "Stop").rect;
                            let send = send_button(ui, true).rect;
                            rects = Some((stop, send));
                        });
                    });
                    inner_rect = vertical.response.rect;
                });
                let (stop, send) = rects.unwrap();
                for button in [stop, send] {
                    assert_eq!(button.size(), egui::Vec2::splat(BUTTON_SIZE));
                    assert!(
                        (button.bottom() - inner_rect.bottom()).abs() < 1.0,
                        "{button:?} in {inner_rect:?}"
                    );
                }
                assert!(
                    (stop.right() - inner_rect.right()).abs() < 1.0,
                    "{stop:?} in {inner_rect:?}"
                );
                assert!(send.right() < stop.left(), "{send:?} {stop:?}");
            })
            .drop_without_applying_deltas();
        }
    }

    #[test]
    fn enter_and_cmd_enter_do_default_and_opposite_while_streaming() {
        use xade_core::{Delivery, SessionStatus};
        let run_key = |send_mode: SendMode, modifiers: egui::Modifiers| {
            let ctx = egui::Context::default();
            crate::settings::theme::apply(&ctx);
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let env = Env {
                presnap: None,
                member_checks: None,
                workspace_last_edit: None,
                app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                checks_loading: false,
                bridge: &crate::app::Bridge::for_test(),
                take_local_prints: false,
                cmd_tx: &tx,
                providers: &[],
                fork_targets: &[],
                send_mode,
                send_on_enter: true,
                break_all: true,
                ide_context: None,
                focused: true,
                media: &Default::default(),
            };
            let mut v = vm("follow-up".into());
            v.status = SessionStatus::Streaming;
            v.focus_input = true;
            let pass = |v: &mut SessionVm, events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                };
                ctx.run_ui(input, |ui| {
                    show(ui, v, &env);
                })
                .drop_without_applying_deltas();
            };
            // Frame 1 focuses the input box; frame 2 delivers the key press.
            pass(&mut v, vec![]);
            pass(
                &mut v,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
            );
            let sent = rx.try_recv().ok();
            (v.queued.len(), sent)
        };

        // Queue default: Enter queues, Cmd+Enter steers.
        let (queued, sent) = run_key(SendMode::Queue, egui::Modifiers::NONE);
        assert_eq!(queued, 1);
        assert!(sent.is_none());

        let (queued, sent) = run_key(SendMode::Queue, egui::Modifiers::COMMAND);
        assert_eq!(queued, 0);
        assert!(matches!(
            sent,
            Some(ManagerCmd::Send {
                message_id: Some(_),
                delivery: Some(Delivery::Steered),
                ..
            })
        ));

        // Steer default: Enter steers, Cmd+Enter queues.
        let (queued, sent) = run_key(SendMode::Steer, egui::Modifiers::NONE);
        assert_eq!(queued, 0);
        assert!(matches!(
            sent,
            Some(ManagerCmd::Send {
                message_id: Some(_),
                delivery: Some(Delivery::Steered),
                ..
            })
        ));

        let (queued, sent) = run_key(SendMode::Steer, egui::Modifiers::COMMAND);
        assert_eq!(queued, 1);
        assert!(sent.is_none());
    }

    struct Queue {
        vm: SessionVm,
        tx: tokio::sync::mpsc::UnboundedSender<ManagerCmd>,
    }

    /// The composer of a session in `status` with two messages queued, and what it sends.
    fn queue(
        status: SessionStatus,
    ) -> (
        egui_kittest::Harness<'static, Queue>,
        tokio::sync::mpsc::UnboundedReceiver<ManagerCmd>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut v = vm(String::new());
        v.status = status;
        v.queued = ["first".to_string(), "second\nline".to_string()].into();
        let mut harness = egui_kittest::Harness::builder()
            .with_size([700.0, 400.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui_state(
                |ui, queue: &mut Queue| {
                    let media = Default::default();
                    let env = Env {
                        presnap: None,
                        member_checks: None,
                        workspace_last_edit: None,
                        app_started_at: time::OffsetDateTime::UNIX_EPOCH,
                        checks_loading: false,
                        bridge: &crate::app::Bridge::for_test(),
                        take_local_prints: false,
                        cmd_tx: &queue.tx,
                        providers: &[],
                        fork_targets: &[],
                        send_mode: SendMode::Queue,
                        send_on_enter: true,
                        break_all: true,
                        ide_context: None,
                        focused: true,
                        media: &media,
                    };
                    show(ui, &mut queue.vm, &env);
                },
                Queue { vm: v, tx },
            );
        // The spinner of a running turn repaints forever, so `run` would never settle.
        harness.step();
        harness.step();
        (harness, rx)
    }

    #[test]
    fn queued_messages_sit_above_the_box_and_steer_sends_one_into_the_running_turn() {
        use egui_kittest::kittest::Queryable;
        let t = &crate::i18n::t().chat;
        let (mut harness, mut rx) = queue(SessionStatus::Streaming);
        let input = harness.get_by_role(egui::accesskit::Role::MultilineTextInput);
        assert!(harness.get_by_label(t.composer_queued).rect().bottom() <= input.rect().top());
        assert!(harness.get_by_label("second").rect().bottom() <= input.rect().top());

        let steers: Vec<_> = harness.get_all_by_label(t.composer_steer).collect();
        assert_eq!(steers.len(), 2);
        steers[1].click();
        harness.step();
        assert!(
            matches!(
                rx.try_recv(),
                Ok(ManagerCmd::Send { text, delivery: Some(Delivery::Steered), .. }) if text == "second\nline"
            ),
            "the second message goes into the running turn"
        );
        assert!(rx.try_recv().is_err(), "and only that one");
        assert_eq!(harness.state().vm.queued, ["first"]);
    }

    #[test]
    fn the_checks_switch_toggles_checks_and_sends_the_command() {
        use egui_kittest::kittest::Queryable;
        let t = &crate::i18n::t().chat;
        let (mut harness, mut rx) = queue(SessionStatus::Idle);
        assert!(harness.query_by_label(t.checks_switch_on_tip).is_some());
        harness.get_by_label(t.checks_switch_on_tip).click();
        harness.run_steps(2);
        assert!(!harness.state().vm.session.checks_enabled);
        assert!(harness.query_by_label(t.checks_switch_off_tip).is_some());
        assert!(matches!(
            rx.try_recv(),
            Ok(ManagerCmd::SetChecksEnabled { session_id, on: false })
                if session_id == harness.state().vm.session.id
        ));
    }

    #[test]
    fn a_turn_waiting_for_approval_cannot_be_steered() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let t = &crate::i18n::t().chat;
        let (mut harness, mut rx) = queue(SessionStatus::NeedsApproval);
        let steers: Vec<_> = harness.get_all_by_label(t.composer_steer).collect();
        assert!(steers.iter().all(|s| s.accesskit_node().is_disabled()));
        steers[0].click();
        harness.step();
        assert!(rx.try_recv().is_err());
        assert_eq!(harness.state().vm.queued.len(), 2);
    }

    #[test]
    fn the_row_under_the_box_starts_where_the_text_in_the_box_does() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let (mut inside, mut under, mut gap) = (0.0, f32::MAX, 0.0);
        for _ in 0..2 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700.0, 300.0),
                )),
                ..Default::default()
            };
            ctx.run_ui(raw, |ui| {
                let frame = crate::ui::controls::message_box(false).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label("in the box").rect.left()
                });
                inside = frame.inner;
                let row = controls_row(ui, frame.response.rect.width(), |ui| {
                    ui.label("under the box").rect
                });
                under = row.left();
                gap = row.top() - frame.response.rect.bottom();
            })
            .drop_without_applying_deltas();
        }
        assert!(
            (inside - under).abs() < 0.5,
            "{inside} in the box, {under} under it"
        );
        assert!(gap >= f32::from(CONTROLS_GAP), "{gap} under the box");
    }

    #[test]
    fn config_command_is_returned_and_never_sent_or_queued_while_running() {
        use xade_core::{Effort, ProviderId};
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let env = Env {
            presnap: None,
            member_checks: None,
            workspace_last_edit: None,
            app_started_at: time::OffsetDateTime::UNIX_EPOCH,
            checks_loading: false,
            bridge: &crate::app::Bridge::for_test(),
            take_local_prints: false,
            cmd_tx: &tx,
            providers: &[],
            fork_targets: &[],
            send_mode: crate::settings::config::SendMode::Queue,
            send_on_enter: true,
            break_all: true,
            ide_context: None,
            focused: true,
            media: &Default::default(),
        };
        let mut v = vm("/config make it blue".into());
        v.status = SessionStatus::Streaming;
        let screen = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(700.0, 900.0),
        ));
        let mut out = ComposerOut::default();
        for frame in 0..4 {
            let mut raw = egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            };
            if frame == 3 {
                raw.events.push(egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            ctx.run_ui(raw, |ui| {
                ui.scope(|ui| {
                    let id = ui.scope_id().with("composer_input");
                    ui.memory_mut(|m| m.request_focus(id));
                    out = show(ui, &mut v, &env);
                });
            })
            .drop_without_applying_deltas();
        }
        assert_eq!(
            out.config_command,
            Some(crate::settings::ai::ConfigCommand {
                request: Some("make it blue".into()),
                fallback: Some((ProviderId::Claude, "opus".into(), Effort::Default)),
            })
        );
        assert!(v.input.is_empty());
        assert!(v.queued.is_empty());
        assert!(rx.try_recv().is_err(), "never sent or queued");
    }
}
