//! Dragging a file from the sidebar onto a chat, and dropping OS files onto one.

use std::path::PathBuf;

use egui::{CornerRadius, Pos2, Rect};

use super::layout::{PaneId, WorkspaceLayout};
use super::tab_drag::{self, PaneGeom};
use super::WindowKind;
use crate::app::{App, View};
use crate::settings::theme;

/// A file being dragged from the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct FileDrag {
    pub path: PathBuf,
    pub name: String,
    /// Whether `path` can be opened in a non-chat pane as an editor tab.
    pub openable: bool,
}

/// What dropping files on a pane or the app canvas does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileDropTarget {
    /// Attach `#path` mentions into this chat (`Session` or `MultiSession`).
    Chat(WindowKind),
    /// Open supported files as new editor tabs in this non-chat pane.
    OpenInPane(PaneId),
    /// Open supported files as regular file windows (not over a session or the sidebar).
    OpenNew,
}

/// Where a dragged file would land and the region to highlight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropHit {
    pub target: FileDropTarget,
    pub highlight: Rect,
    pub radius: CornerRadius,
}

fn is_chat(kind: WindowKind) -> bool {
    matches!(kind, WindowKind::Session(_) | WindowKind::MultiSession(_))
}

/// Where dropping a file at `pos` lands. Drops over `sidebar` are ignored (`None`). Otherwise
/// `panes` run back to front (the topmost pane containing `pos` wins: chat tabs/panes attach,
/// non-chat panes open in that pane), and anywhere else opens supported files as regular file
/// windows (highlighting `canvas`).
pub fn hit_test(
    pos: Pos2,
    panes: &[PaneGeom],
    layout: &WorkspaceLayout,
    sidebar: Rect,
    canvas: Rect,
) -> Option<DropHit> {
    if !sidebar.is_negative() && sidebar.contains(pos) {
        return None;
    }
    if let Some(p) = panes.iter().rev().find(|p| p.rect.contains(pos)) {
        let pane = layout.pane(p.id)?;
        let pane_highlight = if p.collapsed { p.bar } else { p.rect };
        if p.bar.contains(pos) {
            if let Some((idx, tab_rect)) = p.tab_rects.iter().find(|(_, r)| r.contains(pos)) {
                let kind = pane.tabs.get(*idx).copied()?;
                return Some(if is_chat(kind) {
                    DropHit {
                        target: FileDropTarget::Chat(kind),
                        highlight: *tab_rect,
                        radius: CornerRadius::same(theme::CHIP_RADIUS),
                    }
                } else {
                    DropHit {
                        target: FileDropTarget::OpenInPane(p.id),
                        highlight: pane_highlight,
                        radius: CornerRadius::same(theme::PANE_RADIUS),
                    }
                });
            }
            let kind = pane.active_tab()?;
            let target = if is_chat(kind) {
                FileDropTarget::Chat(kind)
            } else {
                FileDropTarget::OpenInPane(p.id)
            };
            return Some(DropHit {
                target,
                highlight: pane_highlight,
                radius: CornerRadius::same(theme::PANE_RADIUS),
            });
        }
        if !p.collapsed {
            let kind = pane.active_tab()?;
            let target = if is_chat(kind) {
                FileDropTarget::Chat(kind)
            } else {
                FileDropTarget::OpenInPane(p.id)
            };
            return Some(DropHit {
                target,
                highlight: p.rect,
                radius: CornerRadius::same(theme::PANE_RADIUS),
            });
        }
    }
    Some(DropHit {
        target: FileDropTarget::OpenNew,
        highlight: canvas,
        radius: CornerRadius::same(theme::PANE_RADIUS),
    })
}

/// Where an OS file drop lands. When a pointer position is known, `hit_test` decides (sidebar is
/// ignored, sessions attach, non-chat panes open in that pane, empty canvas opens a new file).
/// With no pointer position (macOS), `fallback` attaches to the focused/only chat if one is open,
/// otherwise opens as a regular file.
pub fn os_drop_target(
    pointer: Option<Pos2>,
    panes: &[PaneGeom],
    layout: &WorkspaceLayout,
    sidebar: Rect,
    canvas: Rect,
    fallback: Option<WindowKind>,
) -> Option<DropHit> {
    if let Some(pos) = pointer {
        return hit_test(pos, panes, layout, sidebar, canvas);
    }
    if let Some(target) = fallback {
        let highlight = layout
            .pane_of(target)
            .and_then(|id| panes.iter().find(|p| p.id == id))
            .map_or(Rect::NOTHING, |p| if p.collapsed { p.bar } else { p.rect });
        return Some(DropHit {
            target: FileDropTarget::Chat(target),
            highlight,
            radius: CornerRadius::same(theme::PANE_RADIUS),
        });
    }
    Some(DropHit {
        target: FileDropTarget::OpenNew,
        highlight: canvas,
        radius: CornerRadius::same(theme::PANE_RADIUS),
    })
}

/// Cancels a sidebar file drag on Esc before any shortcut sees the key and uses it up.
pub fn cancel_on_escape(app: &mut App, ctx: &egui::Context) {
    if app.file_drag.is_some()
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        app.file_drag = None;
    }
}

/// Follows a sidebar file drag and paints either it or an OS file drop's target.
pub fn drive(app: &mut App, ctx: &egui::Context) {
    if let Some(drag) = app.file_drag.clone() {
        let (primary_down, cancel) = ctx.input(|i| {
            (
                i.pointer.primary_down(),
                i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed(),
            )
        });
        if cancel {
            app.file_drag = None;
            return;
        }
        let pos = ctx.pointer_latest_pos();
        let hit = pos
            .and_then(|p| {
                hit_test(
                    p,
                    &app.pane_geoms,
                    &app.layout,
                    app.sidebar_rect,
                    app.drop_canvas_rect,
                )
            })
            .filter(|hit| drag.openable || matches!(hit.target, FileDropTarget::Chat(_)));
        if primary_down {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(hit) = hit {
                if !hit.highlight.is_negative() {
                    tab_drag::paint_wash(ctx, hit.highlight, hit.radius);
                }
            }
            if let Some(pos) = pos {
                tab_drag::paint_ghost(ctx, "file_drag_ghost", pos, &drag.name, None);
            }
            ctx.request_repaint();
            return;
        }
        app.file_drag = None;
        if let Some(hit) = hit {
            app.apply_file_drop(hit.target, &[drag.path]);
            ctx.request_repaint();
        }
    } else if let Some(pos) = super::wayland_dnd::hover(&app.wayland_dnd) {
        if let Some(hit) = hit_test(
            pos,
            &app.pane_geoms,
            &app.layout,
            app.sidebar_rect,
            app.drop_canvas_rect,
        ) {
            if !hit.highlight.is_negative() {
                tab_drag::paint_wash(ctx, hit.highlight, hit.radius);
            }
        }
    } else if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
        let pointer = ctx.pointer_latest_pos();
        let fallback = (app.view == View::Workspace)
            .then(|| app.os_drop_fallback())
            .flatten();
        if let Some(hit) = os_drop_target(
            pointer,
            &app.pane_geoms,
            &app.layout,
            app.sidebar_rect,
            app.drop_canvas_rect,
            fallback,
        ) {
            if !hit.highlight.is_negative() {
                tab_drag::paint_wash(ctx, hit.highlight, hit.radius);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::editor::EditorId;
    use crate::workspace::layout::{PaneId, SplitDir};
    use egui::{pos2, vec2};
    use xade_core::{MultiSessionId, SessionId};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    fn bar(rect: Rect) -> Rect {
        Rect::from_min_size(rect.min, vec2(rect.width(), 30.0))
    }

    fn tab(i: usize, x: f32) -> (usize, Rect) {
        (i, Rect::from_min_size(pos2(x, 0.0), vec2(100.0, 30.0)))
    }

    fn geom(id: PaneId, r: Rect, collapsed: bool, tabs: usize) -> PaneGeom {
        PaneGeom {
            id,
            rect: r,
            bar: bar(r),
            collapsed,
            tab_rects: (0..tabs)
                .map(|i| tab(i, r.left() + 100.0 * i as f32))
                .collect(),
            tabs,
        }
    }

    #[test]
    fn a_chat_tab_in_the_bar_targets_that_tab() {
        let (s, editor) = (SessionId::new(), EditorId(1));
        let mut layout = WorkspaceLayout::default();
        let id = layout.add_tab(WindowKind::Editor(editor));
        layout.add_tab(WindowKind::Session(s));
        // The editor stays active; the session tab is behind it.
        layout.focus_tab_index(id, 0);
        let g = geom(id, rect(0.0, 0.0, 400.0, 300.0), false, 2);
        let session_tab = g.tab_rects[1].1;
        let hit = hit_test(
            session_tab.center(),
            std::slice::from_ref(&g),
            &layout,
            Rect::NOTHING,
            Rect::NOTHING,
        )
        .expect("a chat tab");
        assert_eq!(hit.target, FileDropTarget::Chat(WindowKind::Session(s)));
        assert_eq!(hit.highlight, session_tab);
        let editor_tab = g.tab_rects[0].1;
        let hit = hit_test(
            editor_tab.center(),
            std::slice::from_ref(&g),
            &layout,
            Rect::NOTHING,
            Rect::NOTHING,
        )
        .expect("editor tab opens in pane");
        assert_eq!(hit.target, FileDropTarget::OpenInPane(id));
        assert_eq!(hit.highlight, g.rect);
    }

    #[test]
    fn empty_bar_space_targets_the_active_chat_with_the_right_highlight() {
        let (s, m) = (SessionId::new(), MultiSessionId::new());
        let mut layout = WorkspaceLayout::default();
        let id = layout.add_tab(WindowKind::Session(s));
        layout.add_tab(WindowKind::MultiSession(m));
        layout.focus_tab_index(id, 1);
        let r = rect(0.0, 0.0, 400.0, 300.0);
        let expanded = geom(id, r, false, 2);
        let pos = pos2(350.0, 15.0);
        let hit = hit_test(
            pos,
            std::slice::from_ref(&expanded),
            &layout,
            Rect::NOTHING,
            Rect::NOTHING,
        )
        .expect("bar space");
        assert_eq!(
            hit.target,
            FileDropTarget::Chat(WindowKind::MultiSession(m))
        );
        assert_eq!(hit.highlight, r);

        let mut collapsed = expanded;
        collapsed.collapsed = true;
        let hit = hit_test(
            pos,
            std::slice::from_ref(&collapsed),
            &layout,
            Rect::NOTHING,
            Rect::NOTHING,
        )
        .expect("collapsed bar");
        assert_eq!(
            hit.target,
            FileDropTarget::Chat(WindowKind::MultiSession(m))
        );
        assert_eq!(hit.highlight, collapsed.bar);
    }

    #[test]
    fn sidebar_takes_no_drop_and_non_chat_or_canvas_opens_files() {
        let (s, editor) = (SessionId::new(), EditorId(1));
        let mut layout = WorkspaceLayout::default();
        let session_pane = layout.add_tab(WindowKind::Session(s));
        let editor_pane =
            layout.open_in_new_window(WindowKind::Editor(editor), Some(SplitDir::Right));
        let sidebar = rect(0.0, 0.0, 180.0, 600.0);
        let canvas = rect(180.0, 0.0, 820.0, 600.0);
        let session = geom(session_pane, rect(200.0, 0.0, 300.0, 300.0), true, 1);
        let editor = geom(editor_pane, rect(500.0, 0.0, 400.0, 300.0), false, 1);
        let panes = [session, editor];
        // Drops over the sidebar are ignored.
        assert_eq!(
            hit_test(pos2(80.0, 200.0), &panes, &layout, sidebar, canvas),
            None
        );
        // Empty canvas / below collapsed bar opens as a regular file window.
        let canvas_hit = hit_test(pos2(300.0, 200.0), &panes, &layout, sidebar, canvas)
            .expect("canvas opens new file");
        assert_eq!(canvas_hit.target, FileDropTarget::OpenNew);
        assert_eq!(canvas_hit.highlight, canvas);
        // An active editor pane opens dropped files as new tabs in that pane.
        let body_hit =
            hit_test(pos2(650.0, 200.0), &panes, &layout, sidebar, canvas).expect("editor body");
        assert_eq!(body_hit.target, FileDropTarget::OpenInPane(editor_pane));
        assert_eq!(body_hit.highlight, panes[1].rect);
        let bar_hit =
            hit_test(pos2(750.0, 15.0), &panes, &layout, sidebar, canvas).expect("editor bar");
        assert_eq!(bar_hit.target, FileDropTarget::OpenInPane(editor_pane));
        assert_eq!(bar_hit.highlight, panes[1].rect);
    }

    #[test]
    fn overlapping_panes_use_the_topmost_layer_without_bleeding_through() {
        let (back, front, editor) = (SessionId::new(), SessionId::new(), EditorId(1));
        let mut layout = WorkspaceLayout::default();
        let back_pane = layout.add_tab(WindowKind::Session(back));
        let front_pane =
            layout.open_in_new_window(WindowKind::Session(front), Some(SplitDir::Right));
        let editor_pane =
            layout.open_in_new_window(WindowKind::Editor(editor), Some(SplitDir::Right));
        let panes = [
            geom(back_pane, rect(0.0, 0.0, 600.0, 400.0), false, 1),
            geom(front_pane, rect(300.0, 0.0, 600.0, 400.0), false, 1),
            geom(editor_pane, rect(300.0, 0.0, 600.0, 400.0), false, 1),
        ];
        let overlap = pos2(500.0, 200.0);
        // Front is the editor: it takes the drop to open in its pane instead of bleeding through.
        let hit = hit_test(overlap, &panes, &layout, Rect::NOTHING, Rect::NOTHING)
            .expect("editor on top");
        assert_eq!(hit.target, FileDropTarget::OpenInPane(editor_pane));
        // Without the editor on top, the front chat gets it.
        let hit = hit_test(overlap, &panes[..2], &layout, Rect::NOTHING, Rect::NOTHING)
            .expect("front pane");
        assert_eq!(hit.target, FileDropTarget::Chat(WindowKind::Session(front)));
    }

    #[test]
    fn os_drops_respect_sidebar_panes_canvas_and_macos_fallback() {
        let (s, editor) = (SessionId::new(), EditorId(1));
        let mut layout = WorkspaceLayout::default();
        let session_pane = layout.add_tab(WindowKind::Session(s));
        let editor_pane =
            layout.open_in_new_window(WindowKind::Editor(editor), Some(SplitDir::Right));
        let sidebar = rect(0.0, 0.0, 150.0, 500.0);
        let canvas = rect(150.0, 0.0, 850.0, 500.0);
        let session = geom(session_pane, rect(160.0, 0.0, 340.0, 300.0), false, 1);
        let editor = geom(editor_pane, rect(500.0, 0.0, 400.0, 300.0), false, 1);
        let panes = [session, editor];
        let fallback = Some(WindowKind::Session(s));

        // No pointer (macOS): the fallback takes it when a chat is open, else opens as a file.
        let hit =
            os_drop_target(None, &panes, &layout, sidebar, canvas, fallback).expect("fallback");
        assert_eq!(hit.target, FileDropTarget::Chat(WindowKind::Session(s)));
        assert_eq!(hit.highlight, panes[0].rect);

        let hit = os_drop_target(None, &panes, &layout, sidebar, canvas, None).expect("open new");
        assert_eq!(hit.target, FileDropTarget::OpenNew);
        assert_eq!(hit.highlight, canvas);

        // Pointer over the sidebar: ignored.
        assert_eq!(
            os_drop_target(
                Some(pos2(50.0, 150.0)),
                &panes,
                &layout,
                sidebar,
                canvas,
                fallback
            ),
            None
        );

        // Pointer on empty canvas: opens as a regular file instead of falling back to chat.
        let hit = os_drop_target(
            Some(pos2(950.0, 450.0)),
            &panes,
            &layout,
            sidebar,
            canvas,
            fallback,
        )
        .expect("empty canvas");
        assert_eq!(hit.target, FileDropTarget::OpenNew);
        assert_eq!(hit.highlight, canvas);

        // Pointer over the chat: it picks the chat.
        let hit = os_drop_target(
            Some(pos2(200.0, 150.0)),
            &panes,
            &layout,
            sidebar,
            canvas,
            fallback,
        )
        .expect("session pane");
        assert_eq!(hit.target, FileDropTarget::Chat(WindowKind::Session(s)));
        assert_eq!(hit.highlight, panes[0].rect);

        // Pointer over an editor: opens in the editor pane, not the session fallback.
        let hit = os_drop_target(
            Some(pos2(600.0, 150.0)),
            &panes,
            &layout,
            sidebar,
            canvas,
            fallback,
        )
        .expect("editor pane");
        assert_eq!(hit.target, FileDropTarget::OpenInPane(editor_pane));
        assert_eq!(hit.highlight, panes[1].rect);

        // A fallback whose pane was not drawn has nothing to highlight.
        let hit = os_drop_target(None, &[], &layout, sidebar, canvas, fallback).expect("fallback");
        assert!(hit.highlight.is_negative());
    }
}
