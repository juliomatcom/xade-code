//! One window's frame, movement and the diff modal.

use super::*;

/// Whether this window's `Area` should accept drag-to-move this frame: only on a left-button
/// interaction on the custom top bar, or on the left/top resize borders (which egui gates on
/// `movable` for `LEFT_TOP`-pivoted windows). Body drags and right/middle-button drags never move
/// the window.
#[allow(clippy::too_many_arguments)]
pub(super) fn window_movable(
    win_rect: Option<Rect>,
    collapsed: bool,
    side_grab: f32,
    corner_grab: f32,
    hover_pos: Option<egui::Pos2>,
    press_origin: Option<egui::Pos2>,
    primary_down: bool,
    controls: &[Rect],
) -> bool {
    let Some(rect) = win_rect else {
        return false;
    };
    let header_bottom = (rect.min.y + TAB_BAR_HEIGHT + 2.0).min(rect.max.y);
    let header = Rect::from_min_max(rect.min, egui::pos2(rect.max.x, header_bottom));
    let on_resize_edge = |p: egui::Pos2| {
        if collapsed {
            return false;
        }
        let left = Rect::from_min_max(rect.left_top(), rect.left_bottom())
            .expand2(egui::vec2(side_grab, corner_grab));
        let top = Rect::from_min_max(rect.left_top(), rect.right_top())
            .expand2(egui::vec2(corner_grab, side_grab));
        left.contains(p) || top.contains(p)
    };
    let allowed = |p: egui::Pos2| {
        (header.contains(p) && !controls.iter().any(|z| z.contains(p))) || on_resize_edge(p)
    };
    if primary_down {
        press_origin.is_some_and(allowed)
    } else {
        hover_pos.is_some_and(allowed)
    }
}

/// One session window, a rounded pane with a thin accent ring while `focused`; `applying` forces
/// its rect for this frame only.
#[allow(clippy::too_many_arguments)]
pub(super) fn window<'a>(
    id: Id,
    fill: egui::Color32,
    focused: bool,
    collapsed: bool,
    movable: bool,
    area: Rect,
    applying: Option<Rect>,
    default_pos: egui::Pos2,
) -> egui::Window<'a> {
    let win = egui::Window::new("session")
        .id(id)
        .title_bar(false)
        .movable(movable)
        // While the size is being forced the window's previous size may still be wrong, and
        // constraining against it would shove the window off its tile.
        .constrain(false)
        .min_size([100.0, if collapsed { 20.0 } else { 80.0 }])
        .resizable(!collapsed)
        .frame(pane_frame(fill, focused));
    match applying {
        Some(r) => win.current_pos(r.min).fixed_size(r.size()),
        None => win
            .constrain_to(area)
            .default_size(DEFAULT_SIZE)
            .default_pos(default_pos),
    }
}

/// A pane's frame. The ring is always 1 pt wide, transparent when unfocused, so focusing never
/// moves the content.
pub(super) fn pane_frame(fill: egui::Color32, focused: bool) -> egui::Frame {
    let ring = if focused {
        theme::accent().gamma_multiply(0.6)
    } else {
        egui::Color32::TRANSPARENT
    };
    egui::Frame::new()
        .fill(fill)
        .corner_radius(theme::PANE_RADIUS)
        .stroke(egui::Stroke::new(1.0, ring))
}

/// Draws the session's diff modal, when open, and applies its decision.
pub(super) fn diff_modal_for(
    ctx: &egui::Context,
    id: SessionId,
    vm: &mut crate::app::SessionVm,
    env: &Env,
) -> Option<PathBuf> {
    let diff = vm.diff.as_ref()?;
    let pending = vm
        .pending_permission
        .as_ref()
        .filter(|p| p.tool_use_id == diff.tool_use_id)
        .map(|p| p.request_id.clone());
    let rel = diff
        .data
        .path
        .strip_prefix(&vm.cwd)
        .unwrap_or(&diff.data.path)
        .display()
        .to_string();
    // Not while a review of this session runs: one at a time.
    let reviewers = if vm.review_running.is_some() {
        Vec::new()
    } else {
        vm.reviewers.clone()
    };
    let action = modal::show(
        ctx,
        Id::unique(("diff", id)),
        &diff.data,
        &rel,
        pending.is_some(),
        &reviewers,
    );
    let mut open = None;
    let decision = match action {
        ModalAction::Accept => Some((true, false)),
        ModalAction::AcceptAuto => Some((true, true)),
        ModalAction::Cancel => Some((false, false)),
        ModalAction::Close => {
            vm.diff = None;
            None
        }
        ModalAction::OpenInXade => {
            open = vm.diff.take().map(|d| d.data.path);
            None
        }
        ModalAction::Review(by) => {
            // The window picks it up with its own header's choice.
            vm.diff = None;
            vm.review_pick = Some(by);
            None
        }
        ModalAction::None => None,
    };
    if let (Some((allow, enable_auto)), Some(request_id)) = (decision, pending) {
        let _ = env.cmd_tx.send(ManagerCmd::RespondPermission {
            session_id: id,
            request_id,
            allow,
            enable_auto,
            updated_input: None,
        });
        if enable_auto {
            vm.session.auto_mode = true;
        }
        vm.pending_permission = None;
        vm.diff = None;
    }
    open
}
