//! Notes above the input and the running-subagents badge.

use egui::RichText;
use xade_core::SessionStatus;

use super::controls::effort_label;
use super::meters::fmt_tokens;
use crate::agents::running::{self, CacheKind};
use crate::app::SessionVm;
use crate::settings::theme;
use crate::ui::icons;
use crate::workspace::Env;

/// Shown above the input when the prompt cache has expired: the next message resends the whole
/// context at full price. While the cache is warm there is nothing worth saying.
pub(super) fn send_note(
    context_tokens: u64,
    last_activity: time::OffsetDateTime,
    now: time::OffsetDateTime,
) -> Option<String> {
    if context_tokens == 0 {
        return None;
    }
    let (_, kind) = running::cache_label(last_activity, now);
    (kind == CacheKind::Expired)
        .then(|| (crate::i18n::t().chat.note_cache_expired)(&fmt_tokens(context_tokens)))
}

/// A warning line with the warning icon, above the input.
/// Says what changed since the last message and what the next one costs for it: a different
/// model or thinking effort resends the whole context at full price.
pub(super) fn settings_note(vm: &SessionVm, env: &Env) -> Option<String> {
    let t = &crate::i18n::t().chat;
    let context = vm.session.usage.context_tokens_used;
    if context == 0 {
        return None;
    }
    let models = env
        .providers
        .iter()
        .find(|p| p.id() == vm.session.provider_id)
        .map(|p| p.models())
        .unwrap_or_default();
    let label = |id: &str| {
        models
            .iter()
            .find(|m| m.id == id)
            .map_or_else(|| id.to_string(), |m| m.label.clone())
    };
    let mut changes = Vec::new();
    if vm.session.effort != vm.sent_effort {
        changes.push((t.note_effort_changed)(
            effort_label(vm.sent_effort),
            effort_label(vm.session.effort),
        ));
    }
    if vm.session.model_id != vm.sent_model {
        changes.push((t.note_model_changed)(
            &label(&vm.sent_model),
            &label(&vm.session.model_id),
        ));
    }
    if changes.is_empty() {
        return None;
    }
    Some((t.note_resend)(&changes.join("; "), &fmt_tokens(context)))
}

/// Says what the next message carries besides itself after a provider change.
pub(super) fn handoff_note(vm: &SessionVm, env: &Env) -> Option<String> {
    let t = &crate::i18n::t().chat;
    let note = vm.handoff?;
    let name = env
        .providers
        .iter()
        .find(|p| p.id() == vm.session.provider_id)?
        .display_name();
    // About four bytes to a token.
    let tokens = fmt_tokens(note.bytes as u64 / 4);
    Some(if note.resumed {
        (t.note_handoff_back)(name, note.messages, &tokens)
    } else {
        (t.note_handoff_new)(name, &tokens)
    })
}

/// Subagents (the `Task` / `Agent` tool) whose call has no result yet; none once the turn ended.
/// Reads `vm.transcript`, synced by the caller.
pub(super) fn running_subagents(vm: &SessionVm) -> usize {
    if !matches!(
        vm.status,
        SessionStatus::Streaming | SessionStatus::NeedsApproval
    ) {
        return 0;
    }
    vm.transcript.open_subagents()
}

/// A pill toggling the subagent chat; returns whether it was clicked.
pub(super) fn subagent_badge(ui: &mut egui::Ui, count: usize, active: bool) -> bool {
    let t = &crate::i18n::t().chat;
    let frame = egui::Frame::new()
        .fill(if active {
            theme::claude().gamma_multiply(0.25)
        } else {
            egui::Color32::TRANSPARENT
        })
        .stroke(egui::Stroke::new(1.0, theme::claude()))
        .corner_radius(crate::ui::controls::BADGE_RADIUS)
        .inner_margin(egui::Margin::symmetric(6, 0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                crate::ui::spinner(ui, 10.0);
                let text = (t.subagent_running)(count);
                ui.label(RichText::new(text).small().color(theme::claude()));
            });
        });
    let resp = ui
        .interact(
            frame.response.rect,
            ui.scope_id().with("subagent_badge"),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if active {
            t.subagent_close_tip
        } else {
            t.subagent_open_tip
        });
    ui.add_space(4.0);
    resp.clicked()
}

pub(crate) fn note_frame(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, theme::warn()))
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(icons::with(icons::WARNING, text))
                        .small()
                        .color(theme::warn()),
                )
                .wrap(),
            );
        });
    ui.add_space(4.0);
}

/// How long a refused-attachment note stays above the input.
pub(crate) const ATTACH_NOTE_TTL: std::time::Duration = std::time::Duration::from_secs(10);

/// Shows `message` above the input for a while.
pub fn set_attach_note(vm: &mut SessionVm, message: String) {
    vm.attach_note = Some((message, std::time::Instant::now()));
}

/// Shows an attachment warning above the input box until `ATTACH_NOTE_TTL` passes.
pub(crate) fn show_attach_note(ui: &mut egui::Ui, note: &mut Option<(String, std::time::Instant)>) {
    if let Some((text, at)) = note.as_ref() {
        if at.elapsed() >= ATTACH_NOTE_TTL {
            *note = None;
        } else {
            ui.ctx()
                .request_repaint_after(ATTACH_NOTE_TTL.saturating_sub(at.elapsed()));
            note_frame(ui, text);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::chat::composer::send_now;
    use crate::chat::composer::test_support::{height_with_note, vm};
    use time::OffsetDateTime;
    use xade_core::{Effort, Role};

    #[test]
    fn a_refused_attachment_note_adds_a_row_above_the_input_and_expires() {
        let plain = height_with_note(None);
        let now = std::time::Instant::now();
        let noted = height_with_note(Some(("Not attached: a.zip (binary).".into(), now)));
        assert!(noted > plain + 10.0, "note row: {plain} -> {noted}");
        let old = now - ATTACH_NOTE_TTL - std::time::Duration::from_secs(1);
        let expired = height_with_note(Some(("stale".into(), old)));
        assert!((expired - plain).abs() < 1.0, "expired note is gone");
    }

    #[test]
    fn a_changed_effort_is_named_with_the_previous_one_and_clears_on_send() {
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
        let mut v = vm(String::new());
        v.sent_model.clone_from(&v.session.model_id);
        v.sent_effort = Effort::High;
        v.session.effort = Effort::Low;
        assert!(settings_note(&v, &env).is_none(), "nothing to resend yet");
        v.session.usage.context_tokens_used = 42_000;
        let note = settings_note(&v, &env).unwrap();
        assert!(note.contains("changed from High to Low"), "{note}");
        assert!(note.contains("42"), "{note}");
        v.session.effort = Effort::High;
        assert!(settings_note(&v, &env).is_none(), "changed back");
        v.session.effort = Effort::Low;
        send_now(&mut v, &env, "go".into(), None);
        assert!(
            settings_note(&v, &env).is_none(),
            "the message went out with Low"
        );
    }

    #[test]
    fn a_new_provider_is_named_with_what_it_gets() {
        let providers: [std::sync::Arc<dyn xade_core::AgentProvider>; 1] =
            [std::sync::Arc::new(crate::app::StubProvider::claude())];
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
            providers: &providers,
            fork_targets: &[],
            send_mode: crate::settings::config::SendMode::Queue,
            send_on_enter: false,
            break_all: true,
            ide_context: None,
            focused: false,
            media: &Default::default(),
        };
        let mut v = vm(String::new());
        assert_eq!(handoff_note(&v, &env), None);
        let mut note = xade_runtime::HandoffNote {
            resumed: false,
            messages: 9,
            bytes: 8_000,
        };
        v.handoff = Some(note);
        let text = handoff_note(&v, &env).unwrap();
        assert!(text.starts_with("Claude gets this conversation"), "{text}");
        assert!(text.contains("~2.0k tokens"), "{text}");
        note.resumed = true;
        v.handoff = Some(note);
        let text = handoff_note(&v, &env).unwrap();
        assert!(text.contains("gets the 9 messages it missed"), "{text}");
        note.messages = 1;
        v.handoff = Some(note);
        let text = handoff_note(&v, &env).unwrap();
        assert!(text.contains("gets the message it missed"), "{text}");
    }

    #[test]
    fn subagents_count_calls_without_results_while_busy() {
        let mut v = vm(String::new());
        let call = |v: &mut SessionVm, role, name: Option<&str>, id: &str| {
            let mut m = crate::app::new_message(v, role, String::new(), Some(id.into()));
            m.tool_name = name.map(Into::into);
            v.messages.push(m);
        };
        call(&mut v, Role::ToolCall, Some("Agent"), "a");
        call(&mut v, Role::ToolCall, Some("Agent"), "b");
        call(&mut v, Role::ToolCall, Some("Bash"), "c");
        call(&mut v, Role::ToolResult, None, "a");
        v.status = SessionStatus::Streaming;
        v.transcript.sync(&v.messages);
        assert_eq!(running_subagents(&v), 1);
        v.status = SessionStatus::Idle;
        assert_eq!(running_subagents(&v), 0);
    }

    #[test]
    fn send_note_only_appears_once_the_cache_expired() {
        let now = OffsetDateTime::now_utc();
        let old = now - time::Duration::hours(2);
        assert!(send_note(0, old, now).is_none());
        assert!(send_note(42_000, now, now).is_none());
        let text = send_note(42_000, old, now).unwrap();
        assert!(
            text.contains("~42.0k tokens") && text.contains("full price"),
            "{text}"
        );
    }
}
