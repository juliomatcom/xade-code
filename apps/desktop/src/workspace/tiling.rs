//! Keeping the panes on the tiles of the split tree.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SidebarRetile {
    Idle,
    /// Sidebar moved recently; wait for it to settle before re-tiling.
    Waiting(Duration),
    /// Debounce settled: re-tile now even if auto-tiling had been turned off.
    Fire,
}

/// Auto-tiling state: panes are re-tiled while `auto` and the panes, the split tree, the maximized
/// pane or the area change.
/// Any sidebar movement (resize drag or show/hide toggle) schedules a debounced re-tile so windows
/// always reflow cleanly once the sidebar settles.
pub struct Tiling {
    pub auto: bool,
    pub(super) pane_ids: Vec<PaneId>,
    pub(super) maximized: Option<PaneId>,
    /// `WorkspaceLayout::tree_rev` last laid out.
    pub(super) tree_rev: u64,
    pub(super) area: Rect,
    /// Last observed `area.left()` (the sidebar's right edge).
    pub(super) sidebar_edge: Option<f32>,
    /// When `area.left()` last moved; cleared once the debounced re-tile fires.
    pub(super) sidebar_moved_at: Option<Instant>,
}

impl Default for Tiling {
    fn default() -> Self {
        Tiling {
            auto: true,
            pane_ids: Vec::new(),
            maximized: None,
            tree_rev: 0,
            area: Rect::NOTHING,
            sidebar_edge: None,
            sidebar_moved_at: None,
        }
    }
}

impl Tiling {
    /// The top bar's Tile button.
    pub fn retile(&mut self) {
        self.auto = true;
        self.pane_ids.clear();
        self.sidebar_moved_at = None;
    }

    /// Live sidebar splitter drag: re-tile at once without sideways debounce.
    pub fn retile_immediate(&mut self, next_edge: f32) {
        self.sidebar_edge = Some(next_edge);
        self.sidebar_moved_at = None;
        self.auto = true;
        self.pane_ids.clear();
    }

    /// Tracks `area_left` (the sidebar's right edge) and debounces re-tiling when it moves.
    pub(super) fn poll_sidebar(&mut self, area_left: f32, now: Instant) -> SidebarRetile {
        match self.sidebar_edge {
            None => {
                self.sidebar_edge = Some(area_left);
                SidebarRetile::Idle
            }
            Some(prev) if (area_left - prev).abs() > SIDEBAR_MOVE_EPS => {
                self.sidebar_edge = Some(area_left);
                self.sidebar_moved_at = Some(now);
                SidebarRetile::Waiting(SIDEBAR_RETILE_DEBOUNCE)
            }
            Some(_) => {
                let Some(at) = self.sidebar_moved_at else {
                    return SidebarRetile::Idle;
                };
                let elapsed = now.saturating_duration_since(at);
                if elapsed >= SIDEBAR_RETILE_DEBOUNCE {
                    self.retile();
                    SidebarRetile::Fire
                } else {
                    SidebarRetile::Waiting(SIDEBAR_RETILE_DEBOUNCE - elapsed)
                }
            }
        }
    }
}

pub(super) fn differs(a: Rect, b: Rect) -> bool {
    (a.min - b.min).abs().max_elem() > MOVE_TOLERANCE
        || (a.size() - b.size()).abs().max_elem() > MOVE_TOLERANCE
}
