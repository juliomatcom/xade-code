//! Putting saved panes back while their windows open one by one.
//!
//! Sessions open asynchronously and files at once, so windows arrive in any order. The plan
//! sends each to the pane it was saved in, keeps the saved tab order, active tabs and focused
//! pane, and keeps the tree true to the saved splits for the panes that exist so far.

use std::collections::{HashMap, VecDeque};

use crate::windows::saved::{Saved, SavedLayout, SavedTree};
use crate::workspace::layout::{LayoutNode, PaneId, SplitAxis, WorkspaceLayout};
use crate::workspace::WindowKind;

pub struct RestorePlan {
    tree: Option<SavedTree>,
    /// The live pane of each saved pane, once its first window has arrived.
    slots: Vec<Option<PaneId>>,
    /// Each saved pane's active tab, by position (two tabs can be the same window kind).
    active: Vec<usize>,
    /// The saved pane that had the focus.
    focused: usize,
    /// Windows still to arrive: the saved pane and the position in it, first to come first (a
    /// shell saved twice in one folder waits twice).
    waiting: HashMap<Saved, VecDeque<(usize, usize)>>,
    /// Where each placed window sat in its saved pane.
    placed: HashMap<WindowKind, usize>,
}

impl RestorePlan {
    pub fn new(saved: &SavedLayout) -> Self {
        let mut waiting: HashMap<Saved, VecDeque<(usize, usize)>> = HashMap::new();
        for (slot, pane) in saved.panes.iter().enumerate() {
            for (i, tab) in pane.tabs.iter().enumerate() {
                waiting.entry(tab.clone()).or_default().push_back((slot, i));
            }
        }
        RestorePlan {
            tree: saved.tree.clone(),
            slots: vec![None; saved.panes.len()],
            active: saved.panes.iter().map(|p| p.active).collect(),
            focused: saved.focused,
            waiting,
            placed: HashMap::new(),
        }
    }

    /// Every saved window has arrived.
    pub fn is_done(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Places `kind` (saved as `saved`) into its saved pane; false when the plan does not know it.
    pub fn place(&mut self, layout: &mut WorkspaceLayout, kind: WindowKind, saved: &Saved) -> bool {
        let Some(queue) = self.waiting.get_mut(saved) else {
            return false;
        };
        let Some((slot, idx)) = queue.pop_front() else {
            return false;
        };
        if queue.is_empty() {
            self.waiting.remove(saved);
        }
        let activate = self.active[slot] == idx;
        let live = self.slots[slot].filter(|id| layout.pane(*id).is_some());
        match live {
            Some(pane) => {
                // Behind the placed windows saved before this one.
                let at = layout.pane(pane).map_or(0, |p| {
                    p.tabs
                        .iter()
                        .filter(|k| self.placed.get(*k).is_some_and(|i| *i < idx))
                        .count()
                });
                layout.insert_tab_at(pane, kind, at, activate);
            }
            None => {
                let pane = layout.push_pane(kind);
                self.slots[slot] = Some(pane);
                if slot == self.focused {
                    layout.focus_pane(pane);
                }
            }
        }
        self.placed.insert(kind, idx);
        let tree = self.build_tree(layout);
        layout.set_tree(tree);
        true
    }

    /// The saved tree over the panes that exist; a pane the plan does not own hangs off the
    /// right of it.
    fn build_tree(&self, layout: &WorkspaceLayout) -> Option<LayoutNode> {
        let mut tree = self.tree.as_ref().and_then(|t| self.to_layout(t, layout));
        let in_tree: Vec<PaneId> = tree.as_ref().map(LayoutNode::pane_ids).unwrap_or_default();
        for pane in layout.panes.iter().filter(|p| !in_tree.contains(&p.id)) {
            tree = Some(match tree {
                None => LayoutNode::Leaf(pane.id),
                Some(t) => LayoutNode::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: 0.5,
                    first: Box::new(t),
                    second: Box::new(LayoutNode::Leaf(pane.id)),
                },
            });
        }
        tree
    }

    fn to_layout(&self, tree: &SavedTree, layout: &WorkspaceLayout) -> Option<LayoutNode> {
        match tree {
            SavedTree::Leaf(slot) => self
                .slots
                .get(*slot)
                .copied()
                .flatten()
                .filter(|id| layout.pane(*id).is_some())
                .map(LayoutNode::Leaf),
            SavedTree::Split {
                axis,
                ratio,
                first,
                second,
            } => match (
                self.to_layout(first, layout),
                self.to_layout(second, layout),
            ) {
                (Some(first), Some(second)) => Some(LayoutNode::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (only, None) | (None, only) => only,
            },
        }
    }
}

/// The saved tree of the live one; `index` gives each pane's place in the saved pane list.
pub fn to_saved_tree(node: &LayoutNode, index: &HashMap<PaneId, usize>) -> Option<SavedTree> {
    match node {
        LayoutNode::Leaf(id) => index.get(id).copied().map(SavedTree::Leaf),
        LayoutNode::Split {
            axis,
            ratio,
            first,
            second,
        } => match (to_saved_tree(first, index), to_saved_tree(second, index)) {
            (Some(first), Some(second)) => Some(SavedTree::Split {
                axis: *axis,
                ratio: *ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
            (only, None) | (None, only) => only,
        },
    }
}
