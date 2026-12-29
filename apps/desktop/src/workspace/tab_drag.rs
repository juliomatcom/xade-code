//! Dragging a tab: where it would land, the preview that shows it, and the move on release.

use egui::{pos2, vec2, CornerRadius, Id, LayerId, Order, Pos2, Rect, Stroke, Vec2};

use super::layout::{PaneId, SplitDir};
use super::WindowKind;
use crate::app::App;
use crate::settings::theme;

/// Share of a pane's body, from each edge inward, that splits it instead of joining it.
const EDGE: f32 = 0.22;
/// Size of a window dropped free of the tiling.
const DETACHED: Vec2 = vec2(560.0, 420.0);

/// The tab being dragged.
#[derive(Clone, Debug, PartialEq)]
pub struct TabDrag {
    pub from: PaneId,
    pub kind: WindowKind,
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DropTarget {
    /// Between the tabs of a pane; `insert_at` counts the tabs before the drag leaves its own.
    TabBar { pane: PaneId, insert_at: usize },
    /// A new pane split from `pane`'s `dir` side.
    Split { pane: PaneId, dir: SplitDir },
    /// The end of another pane's tabs.
    PaneCenter { pane: PaneId },
    /// A window of its own, split from the dragged tab's pane toward `dir`.
    Detach { dir: SplitDir },
}

/// What the drag sees of a pane this frame.
#[derive(Clone, Debug)]
pub struct PaneGeom {
    pub id: PaneId,
    pub rect: Rect,
    pub bar: Rect,
    pub collapsed: bool,
    /// The visible tabs: index and rect.
    pub tab_rects: Vec<(usize, Rect)>,
    pub tabs: usize,
}

/// The gap before the tab whose middle is right of `x`, else after the last visible tab.
pub fn gap_index(tab_rects: &[(usize, Rect)], x: f32) -> usize {
    tab_rects
        .iter()
        .find(|(_, r)| x < r.center().x)
        .map(|(i, _)| *i)
        .unwrap_or_else(|| tab_rects.last().map_or(0, |(i, _)| i + 1))
}

/// A gap counted with the dragged tab still in place, as an index once it has left: a gap after
/// its old place shifts down by one.
pub fn index_after_removal(old: Option<usize>, gap: usize) -> usize {
    match old {
        Some(old) if old < gap => gap - 1,
        _ => gap,
    }
}

/// The side of `from` the pointer left through, `Right` when it is unclear.
fn detach_dir(pos: Pos2, from: Option<Rect>) -> SplitDir {
    let Some(r) = from else {
        return SplitDir::Right;
    };
    let over = [
        (r.left() - pos.x, SplitDir::Left),
        (pos.x - r.right(), SplitDir::Right),
        (r.top() - pos.y, SplitDir::Up),
        (pos.y - r.bottom(), SplitDir::Down),
    ];
    over.into_iter()
        .filter(|(d, _)| *d > 0.0)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(SplitDir::Right, |(_, dir)| dir)
}

/// Where dropping at `pos` lands, `None` when it would change nothing. `panes` run back to front.
pub fn hit_test(pos: Pos2, from: PaneId, panes: &[PaneGeom]) -> Option<DropTarget> {
    let from_geom = panes.iter().find(|p| p.id == from)?;
    let Some(p) = panes.iter().rev().find(|p| p.rect.contains(pos)) else {
        return (from_geom.tabs >= 2).then(|| DropTarget::Detach {
            dir: detach_dir(pos, Some(from_geom.rect)),
        });
    };
    // Alone in its pane, a tab has nowhere to go within it.
    let own_alone = p.id == from && p.tabs < 2;
    if p.bar.contains(pos) {
        return (!own_alone).then(|| DropTarget::TabBar {
            pane: p.id,
            insert_at: gap_index(&p.tab_rects, pos.x),
        });
    }
    if p.collapsed {
        return None;
    }
    let body = Rect::from_min_max(pos2(p.rect.left(), p.bar.bottom()), p.rect.max);
    let (fx, fy) = (
        (pos.x - body.left()) / body.width().max(1.0),
        (pos.y - body.top()) / body.height().max(1.0),
    );
    let (nearest, dir) = [
        (fx, SplitDir::Left),
        (1.0 - fx, SplitDir::Right),
        (fy, SplitDir::Up),
        (1.0 - fy, SplitDir::Down),
    ]
    .into_iter()
    .min_by(|a, b| a.0.total_cmp(&b.0))?;
    if nearest < EDGE {
        (!own_alone).then_some(DropTarget::Split { pane: p.id, dir })
    } else {
        (p.id != from).then_some(DropTarget::PaneCenter { pane: p.id })
    }
}

/// Where `dir` of `body` the preview of a split covers.
fn half(body: Rect, dir: SplitDir) -> Rect {
    let c = body.center();
    match dir {
        SplitDir::Left => Rect::from_min_max(body.min, pos2(c.x, body.max.y)),
        SplitDir::Right => Rect::from_min_max(pos2(c.x, body.min.y), body.max),
        SplitDir::Up => Rect::from_min_max(body.min, pos2(body.max.x, c.y)),
        SplitDir::Down => Rect::from_min_max(pos2(body.min.x, c.y), body.max),
    }
}

/// Sorts `panes` from back to front in the order their windows were drawn this frame.
pub fn sort_by_layer(ctx: &egui::Context, panes: &mut [PaneGeom]) {
    let layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    panes.sort_by_key(|p| {
        let layer = LayerId::new(Order::Middle, super::pane_win_id(p.id));
        layers.iter().position(|l| *l == layer)
    });
}

/// Paints the accent wash and frame showing where a dragged thing would land.
pub fn paint_wash(ctx: &egui::Context, rect: Rect, radius: CornerRadius) {
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("drag_drop_wash")));
    let accent = theme::accent();
    painter.rect_filled(rect, radius, accent.gamma_multiply(0.18));
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.5, accent),
        egui::StrokeKind::Inside,
    );
}

/// Paints the floating label that follows a drag, with an optional smaller second line.
pub fn paint_ghost(
    ctx: &egui::Context,
    id: &'static str,
    pos: Pos2,
    label: &str,
    subtitle: Option<&str>,
) {
    let accent = theme::accent();
    egui::Area::new(Id::unique(id))
        .order(Order::Tooltip)
        .fixed_pos(pos + vec2(14.0, 16.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::bg_raised())
                .stroke(Stroke::new(1.0, accent))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    // The area offers the last label's width, which would wrap a longer one.
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    ui.label(egui::RichText::new(label).color(theme::text()));
                    if let Some(subtitle) = subtitle {
                        ui.label(
                            egui::RichText::new(subtitle)
                                .small()
                                .color(theme::text_muted()),
                        );
                    }
                });
        });
}

/// Draws the drop preview and the tab following the pointer.
pub fn paint(
    ctx: &egui::Context,
    drag: &TabDrag,
    target: Option<DropTarget>,
    panes: &[PaneGeom],
    pos: Pos2,
) {
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("tab_drop_preview")));
    let accent = theme::accent();
    let geom = |id: PaneId| panes.iter().find(|p| p.id == id);
    match target {
        Some(DropTarget::TabBar { pane, insert_at }) => {
            if let Some(p) = geom(pane) {
                let x = match p.tab_rects.iter().find(|(i, _)| *i == insert_at) {
                    Some((_, r)) => r.left(),
                    None => p
                        .tab_rects
                        .last()
                        .map_or(p.bar.left() + 4.0, |(_, r)| r.right()),
                };
                let line =
                    Rect::from_min_max(pos2(x - 1.0, p.bar.top()), pos2(x + 1.0, p.bar.bottom()));
                painter.rect_filled(line, 0.0, accent);
            }
        }
        Some(DropTarget::Split { pane, dir }) => {
            if let Some(p) = geom(pane) {
                let r = theme::PANE_RADIUS;
                let radius = match dir {
                    SplitDir::Left => CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: r,
                        se: 0,
                    },
                    SplitDir::Right => CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: 0,
                        se: r,
                    },
                    SplitDir::Down => CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: r,
                        se: r,
                    },
                    SplitDir::Up => CornerRadius::ZERO,
                };
                paint_wash(
                    ctx,
                    half(
                        Rect::from_min_max(pos2(p.rect.left(), p.bar.bottom()), p.rect.max),
                        dir,
                    ),
                    radius,
                );
            }
        }
        Some(DropTarget::PaneCenter { pane }) => {
            if let Some(p) = geom(pane) {
                paint_wash(ctx, p.rect, CornerRadius::same(theme::PANE_RADIUS));
            }
        }
        Some(DropTarget::Detach { .. }) | None => {}
    }
    let subtitle = matches!(target, Some(DropTarget::Detach { .. }))
        .then_some(crate::i18n::t().windows.tab_drop_new_window);
    paint_ghost(ctx, "tab_drag_ghost", pos, &drag.title, subtitle);
}

/// Cancels a drag on Esc before any shortcut sees the key (Find's bar, a modal) and uses it up.
pub fn cancel_on_escape(app: &mut App, ctx: &egui::Context) {
    if app.tab_drag.is_some()
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        app.tab_drag = None;
    }
}

/// Follows a drag already started: shows where it would land, and on release drops it there
/// (or lets it go when it was cancelled or lands nowhere). `panes` is what the frame drew,
/// sorted back to front by `sort_by_layer`.
pub fn drive(app: &mut App, ctx: &egui::Context, panes: &[PaneGeom]) {
    let Some(drag) = app.tab_drag.clone() else {
        return;
    };
    let alive = app
        .layout
        .pane(drag.from)
        .is_some_and(|p| p.tabs.contains(&drag.kind));
    let (down, cancel) = ctx.input(|i| {
        (
            i.pointer.primary_down(),
            i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed(),
        )
    });
    if !alive || cancel {
        app.tab_drag = None;
        return;
    }
    let pos = ctx.pointer_latest_pos();
    let target = pos.and_then(|p| hit_test(p, drag.from, panes));
    if down {
        if let Some(pos) = pos {
            paint(ctx, &drag, target, panes, pos);
        }
        ctx.request_repaint();
        return;
    }
    app.tab_drag = None;
    if let (Some(target), Some(pos)) = (target, pos) {
        drop_tab(app, &drag, target, pos);
        ctx.request_repaint();
    }
}

/// Moves the dragged tab to `target`. A detached tab of a free-floating workspace lands where
/// it was dropped.
pub fn drop_tab(app: &mut App, drag: &TabDrag, target: DropTarget, pos: Pos2) {
    let TabDrag { from, kind, .. } = *drag;
    let from_tabs = app.layout.pane(from).map_or(0, |p| p.tabs.len());
    let moved = match target {
        DropTarget::TabBar { pane, insert_at } => {
            let old = (pane == from)
                .then(|| app.layout.pane(pane))
                .flatten()
                .and_then(|p| p.tabs.iter().position(|k| *k == kind));
            let at = index_after_removal(old, insert_at);
            app.layout
                .move_tab_to_pane(from, kind, pane, Some(at))
                .then_some(pane)
        }
        DropTarget::PaneCenter { pane } => app
            .layout
            .move_tab_to_pane(from, kind, pane, None)
            .then_some(pane),
        DropTarget::Split { pane, dir } => {
            if !app.tiling.auto {
                app.layout.rebuild_tree_from_rects();
            }
            app.layout.move_tab_to_split(from, kind, pane, dir)
        }
        DropTarget::Detach { dir } => {
            if from_tabs >= 2 {
                app.layout.move_tab_to_new_window(from, kind, dir)
            } else {
                None
            }
        }
    };
    let Some(pane) = moved else {
        return;
    };
    if matches!(target, DropTarget::Detach { .. }) && !app.tiling.auto {
        // Kept inside the area once one has been drawn.
        let area = app.tiling.area;
        let rect = if area.is_negative() {
            Rect::from_min_size(pos, DETACHED)
        } else {
            let size = vec2(DETACHED.x.min(area.width()), DETACHED.y.min(area.height()));
            let min = pos2(
                pos.x
                    .clamp(area.left(), (area.right() - size.x).max(area.left())),
                pos.y
                    .clamp(area.top(), (area.bottom() - size.y).max(area.top())),
            );
            Rect::from_min_size(min, size)
        };
        if let Some(p) = app.layout.pane_mut(pane) {
            p.apply_rect = Some(rect);
        }
    }
    app.activate(kind);
    app.request_composer_focus(kind);
    // An edge split always tiles into the previewed half; a free-floating detach stays where it
    // was dropped (with tiling on, the changed tree re-tiles by itself).
    if matches!(target, DropTarget::Split { .. }) {
        app.tiling.retile();
    }
    app.save_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(i: usize, x: f32) -> (usize, Rect) {
        (i, Rect::from_min_size(pos2(x, 0.0), vec2(100.0, 30.0)))
    }

    fn pane(id: u64, rect: Rect, tabs: usize) -> PaneGeom {
        let bar = Rect::from_min_size(rect.min, vec2(rect.width(), 30.0));
        PaneGeom {
            id: PaneId(id),
            rect,
            bar,
            collapsed: false,
            tab_rects: (0..tabs)
                .map(|i| tab(i, rect.left() + 100.0 * i as f32))
                .collect(),
            tabs,
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    #[test]
    fn the_gap_is_before_the_tab_whose_middle_the_pointer_has_not_passed() {
        let tabs = [tab(0, 0.0), tab(1, 100.0), tab(2, 200.0)];
        assert_eq!(gap_index(&tabs, 10.0), 0);
        assert_eq!(gap_index(&tabs, 49.0), 0);
        assert_eq!(gap_index(&tabs, 51.0), 1);
        assert_eq!(gap_index(&tabs, 249.0), 2);
        assert_eq!(gap_index(&tabs, 251.0), 3);
        assert_eq!(gap_index(&tabs, 999.0), 3);
        assert_eq!(gap_index(&[], 5.0), 0);
        // Tabs scrolled out of view at the left: the gap keeps their count.
        assert_eq!(gap_index(&[tab(2, 0.0), tab(3, 100.0)], 5.0), 2);
    }

    #[test]
    fn a_reorder_counts_the_gap_after_the_tab_has_left() {
        // [a b c d]: a to the gap after c (3) lands at index 2, between c and d.
        assert_eq!(index_after_removal(Some(0), 3), 2);
        // The gaps next to the tab are where it already is.
        assert_eq!(index_after_removal(Some(1), 1), 1);
        assert_eq!(index_after_removal(Some(1), 2), 1);
        // Right to left needs no shift.
        assert_eq!(index_after_removal(Some(3), 1), 1);
        assert_eq!(index_after_removal(Some(2), 2), 2);
        // Another pane's tab is not in the way.
        assert_eq!(index_after_removal(None, 3), 3);
    }

    #[test]
    fn the_tab_bar_gives_an_insertion_gap_and_a_lone_tab_has_no_reorder() {
        let panes = [
            pane(1, rect(0.0, 0.0, 600.0, 400.0), 3),
            pane(2, rect(600.0, 0.0, 600.0, 400.0), 1),
        ];
        assert_eq!(
            hit_test(pos2(120.0, 10.0), PaneId(1), &panes),
            Some(DropTarget::TabBar {
                pane: PaneId(1),
                insert_at: 1
            })
        );
        assert_eq!(
            hit_test(pos2(900.0, 10.0), PaneId(1), &panes),
            Some(DropTarget::TabBar {
                pane: PaneId(2),
                insert_at: 1
            })
        );
        assert_eq!(hit_test(pos2(900.0, 10.0), PaneId(2), &panes), None);
    }

    #[test]
    fn the_edges_of_a_body_split_and_its_middle_joins() {
        let panes = [
            pane(1, rect(0.0, 0.0, 600.0, 430.0), 2),
            pane(2, rect(600.0, 0.0, 600.0, 430.0), 1),
        ];
        let at = |x, y, from| hit_test(pos2(x, y), PaneId(from), &panes);
        // Pane 2's body spans y 30..430: its left edge, right edge, top and bottom.
        assert_eq!(
            at(620.0, 230.0, 1),
            Some(DropTarget::Split {
                pane: PaneId(2),
                dir: SplitDir::Left
            })
        );
        assert_eq!(
            at(1190.0, 230.0, 1),
            Some(DropTarget::Split {
                pane: PaneId(2),
                dir: SplitDir::Right
            })
        );
        assert_eq!(
            at(900.0, 40.0, 1),
            Some(DropTarget::Split {
                pane: PaneId(2),
                dir: SplitDir::Up
            })
        );
        assert_eq!(
            at(900.0, 425.0, 1),
            Some(DropTarget::Split {
                pane: PaneId(2),
                dir: SplitDir::Down
            })
        );
        assert_eq!(
            at(900.0, 230.0, 1),
            Some(DropTarget::PaneCenter { pane: PaneId(2) })
        );
        // Its own pane: an edge splits it off, the middle changes nothing.
        assert_eq!(
            at(10.0, 230.0, 1),
            Some(DropTarget::Split {
                pane: PaneId(1),
                dir: SplitDir::Left
            })
        );
        assert_eq!(at(300.0, 230.0, 1), None);
        // A lone tab cannot split its own pane.
        assert_eq!(at(610.0, 230.0, 2), None);
        assert_eq!(at(900.0, 230.0, 2), None);
    }

    #[test]
    fn a_pane_with_several_tabs_detaches_outside_every_pane() {
        let panes = [
            pane(1, rect(100.0, 100.0, 400.0, 300.0), 2),
            pane(2, rect(500.0, 100.0, 400.0, 300.0), 1),
        ];
        let at = |x, y, from| hit_test(pos2(x, y), PaneId(from), &panes);
        assert_eq!(
            at(20.0, 250.0, 1),
            Some(DropTarget::Detach {
                dir: SplitDir::Left
            })
        );
        assert_eq!(
            at(300.0, 20.0, 1),
            Some(DropTarget::Detach { dir: SplitDir::Up })
        );
        assert_eq!(
            at(300.0, 600.0, 1),
            Some(DropTarget::Detach {
                dir: SplitDir::Down
            })
        );
        assert_eq!(
            at(1000.0, 250.0, 1),
            Some(DropTarget::Detach {
                dir: SplitDir::Right
            })
        );
        // Alone in its pane there is nothing to detach from.
        assert_eq!(at(20.0, 250.0, 2), None);
    }

    #[test]
    fn a_collapsed_pane_only_takes_drops_on_its_bar() {
        let mut collapsed = pane(2, rect(600.0, 0.0, 600.0, 30.0), 1);
        collapsed.collapsed = true;
        let panes = [pane(1, rect(0.0, 0.0, 600.0, 400.0), 2), collapsed];
        assert_eq!(
            hit_test(pos2(620.0, 10.0), PaneId(1), &panes),
            Some(DropTarget::TabBar {
                pane: PaneId(2),
                insert_at: 0
            })
        );
    }

    #[test]
    fn the_topmost_of_overlapping_panes_gets_the_drop() {
        let panes = [
            pane(1, rect(0.0, 0.0, 600.0, 400.0), 2),
            pane(2, rect(300.0, 0.0, 600.0, 400.0), 1),
        ];
        // The later pane is on top where they overlap.
        assert_eq!(
            hit_test(pos2(500.0, 200.0), PaneId(1), &panes),
            Some(DropTarget::PaneCenter { pane: PaneId(2) })
        );
    }
}
