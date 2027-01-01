//! Shared helpers for the composer tests.

use super::{show, ComposerOut};
use crate::app::SessionVm;
use crate::workspace::Env;
use egui::Modifiers;
use time::OffsetDateTime;
use xade_core::{Effort, ProviderId, Session, SessionId, SessionStatus, UsageTotals, WorkspaceId};

pub(crate) fn vm(input: String) -> SessionVm {
    let now = OffsetDateTime::now_utc();
    SessionVm {
        session: Session {
            origin: xade_core::SessionOrigin::default(),
            id: SessionId::new(),
            workspace_id: WorkspaceId::new(),
            provider_id: ProviderId::Claude,
            provider_session_id: None,
            title: "t".into(),
            preview_snippet: String::new(),
            model_id: "opus".into(),
            effort: Effort::Default,
            sent_model_id: String::new(),
            sent_effort: Effort::Default,
            auto_mode: false,
            checks_enabled: true,
            checks_announced: true,
            instructed_session: None,
            usage: UsageTotals::default(),
            created_at: now,
            updated_at: now,
            multi_session_id: None,
            agent_handle: None,
            schedule_status: None,
            archived: false,
            worktree_path: None,
            worktree_landed_at: None,
        },
        main_cwd: "/tmp".into(),
        cwd: "/tmp".into(),
        worktree_exists: false,
        worktree_landing: false,
        worktree_removing: false,
        worktree_error: None,
        request_land: false,
        request_remove_worktree: false,
        active_repo: None,
        status: SessionStatus::Idle,
        pending_turn_start: false,
        background: 0,
        queued: Default::default(),
        messages: Vec::new(),
        live_text: String::new(),
        pre_steer_assistant: Default::default(),
        thinking_tokens: None,
        token_rate: None,
        ttft: None,
        status_text: None,
        pending_permission: None,
        input,
        error: None,
        path_links: Default::default(),
        rich_blocks: Default::default(),
        diff: None,
        changes: Default::default(),
        result_cards: Default::default(),
        check_state: xade_proof::CheckState::default(),
        shell_proxy_inactive: None,
        turn_base: None,
        turn_snapshotting: false,
        rewind: Default::default(),
        checks_changed: None,
        run_checks: false,
        fix_failed: None,
        ask_agent: None,
        computer_on: false,
        computer_waits: false,
        background_checks: Default::default(),
        running_checks: Vec::new(),
        turn_clean: None,
        turn_check_state: None,
        turn_checks: Default::default(),
        local_check: None,
        run_local_check: None,
        run_all: None,
        local_check_runs: Vec::new(),
        local_check_error: None,
        turn_models: Vec::new(),
        prints: Default::default(),
        has_tree_print: false,
        turn_files: Default::default(),
        sent_model: String::new(),
        sent_effort: xade_core::Effort::Default,
        sync: Default::default(),
        mention: Default::default(),
        attach_note: None,
        attaching: 0,
        focus_input: false,
        subagent_msgs: Vec::new(),
        view_subagents: false,
        activity: Default::default(),
        switching: None,
        handoff: None,
        fork_preparing: false,
        review_running: None,
        review_cancelling: false,
        review_pick: None,
        reviewers: Vec::new(),
        provider_names: Vec::new(),
        renaming: None,
        scroll_to_end: false,
        scroll_to_message: None,
        transcript: Default::default(),
        row_heights: Default::default(),
    }
}

/// Height of the composer after a frame, plus where the note's text sits relative to the
/// input box.
pub(super) fn height_with_note(note: Option<(String, std::time::Instant)>) -> f32 {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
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
    v.attach_note = note;
    let mut height = 0.0;
    for _ in 0..3 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 900.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| {
            height = ui.scope(|ui| show(ui, &mut v, &env)).response.rect.height();
        })
        .drop_without_applying_deltas();
    }
    assert_eq!(
        v.attach_note.is_some(),
        height > 0.0 && v.attach_note.is_some()
    );
    height
}

/// The composer's rect after a few frames at this input.
pub(super) fn render(input: String) -> egui::Rect {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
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
    let mut v = vm(input);
    let mut out = egui::Rect::NOTHING;
    for _ in 0..4 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 900.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| {
            out = ui.scope(|ui| show(ui, &mut v, &env)).response.rect;
        })
        .drop_without_applying_deltas();
    }
    out
}

/// The message box in a 700 wide composer.
pub(super) fn box_rect(status: SessionStatus) -> egui::Rect {
    let ctx = egui::Context::default();
    crate::settings::theme::apply(&ctx);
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
    v.status = status;
    let mut rect = egui::Rect::NOTHING;
    for _ in 0..4 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 900.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let from = crate::workspace::find::next_shape(ui);
                    show(ui, &mut v, &env);
                    ui.ctx().graphics(|g| {
                        let list = g.get(ui.layer_id()).into_iter();
                        let boxed = list.flat_map(|l| l.all_entries().skip(from)).find_map(|c| {
                            match &c.shape {
                                egui::Shape::Rect(r)
                                    if r.stroke.width == 1.0
                                        && r.fill == crate::settings::theme::bg_raised() =>
                                {
                                    Some(r.rect)
                                }
                                _ => None,
                            }
                        });
                        if let Some(r) = boxed {
                            rect = r;
                        }
                    });
                });
        })
        .drop_without_applying_deltas();
    }
    rect
}

/// One frame of the composer with `events` fed in; returns what it asked of the app.
pub(super) fn frame(
    ctx: &egui::Context,
    v: &mut SessionVm,
    events: Vec<egui::Event>,
    focus: bool,
) -> ComposerOut {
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
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(700.0, 900.0),
        )),
        events,
        ..Default::default()
    };
    let mut out = ComposerOut::default();
    ctx.run_ui(raw, |ui| {
        if focus {
            let id = ui.scope_id().with("composer_input");
            ui.memory_mut(|m| m.request_focus(id));
        }
        out = show(ui, v, &env);
    })
    .drop_without_applying_deltas();
    out
}

pub(super) fn press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}
