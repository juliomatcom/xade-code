//! The open windows, saved to `windows.txt` beside `settings.json` so a plain launch reopens
//! them in the same panes, tab order and splits.
//!
//! Format `v2`: the header, then per pane `pane <active>` followed by its windows (`session
//! <uuid>`, `multi <uuid>`, `file <path>`, `terminal <folder>`, or `database`, `usage`, `git`,
//! `changes_review`, one per line), then
//! `tree H 0.500 (L 0) (V 0.700 (L 1) (L 2))` (`L n` is pane `n`, `H` left | right, `V` top /
//! bottom, the number is the first child's share). A file without the header is the old flat
//! list of windows, read as one pane.
//!
//! `focus <n>` names the focused pane when it is not the first.
//!
//! Then one `name <uuid>\t<agent>\t<folder>\t<title>` line per chat window ([`Label`]); a
//! reader that does not know them skips them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use xade_core::{MultiSessionId, SessionId};

use crate::workspace::layout::SplitAxis;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Saved {
    Session(SessionId),
    MultiSession(MultiSessionId),
    File(PathBuf),
    /// A shell, reopened in its folder.
    Terminal(PathBuf),
    Database,
    Usage,
    Git,
    ChangesReview,
}

/// What a saved chat window is called, kept so that one which cannot be reopened (its session is
/// no longer in the store) can still be named. Any field may be empty.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Label {
    pub agent: String,
    pub folder: String,
    pub title: String,
}

/// By session or multi-session id.
pub type Labels = BTreeMap<uuid::Uuid, Label>;

/// The labels in the saved file; none for a missing file or one written before they were kept.
pub fn load_labels(path: &Path) -> Labels {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Labels::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut fields = line.strip_prefix("name ")?.split('\t');
            let id = fields.next()?.parse().ok()?;
            let label = Label {
                agent: fields.next()?.to_string(),
                folder: fields.next()?.to_string(),
                title: fields.next()?.to_string(),
            };
            Some((id, label))
        })
        .collect()
}

fn labels_text(labels: &Labels) -> String {
    let field = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    labels
        .iter()
        .map(|(id, l)| {
            format!(
                "name {id}\t{}\t{}\t{}\n",
                field(&l.agent),
                field(&l.folder),
                field(&l.title)
            )
        })
        .collect()
}

/// Where the list lives, next to the settings file.
pub fn path(settings: &Path) -> PathBuf {
    settings.with_file_name("windows.txt")
}

/// One window's line.
fn parse_tab(line: &str) -> Option<Saved> {
    match line.trim_end() {
        "database" => return Some(Saved::Database),
        "usage" => return Some(Saved::Usage),
        "git" => return Some(Saved::Git),
        // `pr_reviewer` and `blast_radius` are what layouts saved under the window's older names use.
        "changes_review" | "pr_reviewer" | "blast_radius" => return Some(Saved::ChangesReview),
        _ => {}
    }
    match line.split_once(' ')? {
        ("session", id) => Some(Saved::Session(SessionId(id.parse().ok()?))),
        ("multi", id) => Some(Saved::MultiSession(MultiSessionId(id.parse().ok()?))),
        ("file", p) => Some(Saved::File(PathBuf::from(p))),
        ("terminal", p) => Some(Saved::Terminal(PathBuf::from(p))),
        _ => None,
    }
}

/// The line for a window; a path with a line break cannot be stored on one line.
fn tab_line(w: &Saved) -> Option<String> {
    let path_line = |kind: &str, p: &Path| {
        let p = p.to_string_lossy();
        (!p.contains('\n')).then(|| format!("{kind} {p}\n"))
    };
    match w {
        Saved::Session(id) => Some(format!("session {}\n", id.0)),
        Saved::MultiSession(id) => Some(format!("multi {}\n", id.0)),
        Saved::File(p) => path_line("file", p),
        Saved::Terminal(p) => path_line("terminal", p),
        Saved::Database => Some("database\n".into()),
        Saved::Usage => Some("usage\n".into()),
        Saved::Git => Some("git\n".into()),
        Saved::ChangesReview => Some("changes_review\n".into()),
    }
}

/// A tabbed pane: its windows in tab order and the active tab.
#[derive(Clone, PartialEq, Debug)]
pub struct SavedPane {
    pub tabs: Vec<Saved>,
    pub active: usize,
}

/// The split tree; `Leaf(i)` is `SavedLayout.panes[i]`.
#[derive(Clone, PartialEq, Debug)]
pub enum SavedTree {
    Leaf(usize),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<SavedTree>,
        second: Box<SavedTree>,
    },
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct SavedLayout {
    pub panes: Vec<SavedPane>,
    pub tree: Option<SavedTree>,
    /// Which of `panes` has the focus.
    pub focused: usize,
}

impl SavedPane {
    /// Keeps the tabs `keep` says yes to, in order; `active` follows to the same tab, or to the
    /// next one kept when its own went.
    pub fn retain(&mut self, mut keep: impl FnMut(&Saved) -> bool) {
        let flags: Vec<bool> = self.tabs.iter().map(&mut keep).collect();
        let kept = flags.iter().filter(|k| **k).count();
        let before = flags[..self.active.min(flags.len())]
            .iter()
            .filter(|k| **k)
            .count();
        let mut flags = flags.into_iter();
        self.tabs.retain(|_| flags.next().unwrap_or(true));
        self.active = before.min(kept.saturating_sub(1));
    }
}

impl SavedTree {
    fn leaves(&self, out: &mut Vec<usize>) {
        match self {
            SavedTree::Leaf(i) => out.push(*i),
            SavedTree::Split { first, second, .. } => {
                first.leaves(out);
                second.leaves(out);
            }
        }
    }

    /// Renumbers leaves through `map` (old index to new); a leaf mapped to `None` is dropped
    /// and its sibling takes the parent's place.
    fn remap(&self, map: &[Option<usize>]) -> Option<SavedTree> {
        match self {
            SavedTree::Leaf(i) => map.get(*i).copied().flatten().map(SavedTree::Leaf),
            SavedTree::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.remap(map), second.remap(map)) {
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

    /// Equal-width left-to-right chain of `n` panes.
    fn chain(from: usize, n: usize) -> Option<SavedTree> {
        match n.checked_sub(from)? {
            0 => None,
            1 => Some(SavedTree::Leaf(from)),
            left => Some(SavedTree::Split {
                axis: SplitAxis::Horizontal,
                ratio: (1.0 / left as f32).clamp(
                    crate::workspace::layout::MIN_SPLIT_RATIO,
                    crate::workspace::layout::MAX_SPLIT_RATIO,
                ),
                first: Box::new(SavedTree::Leaf(from)),
                second: Box::new(SavedTree::chain(from + 1, n)?),
            }),
        }
    }

    fn write(&self, top: bool, out: &mut String) {
        match self {
            SavedTree::Leaf(i) if top => out.push_str(&format!("L {i}")),
            SavedTree::Leaf(i) => out.push_str(&format!("(L {i})")),
            SavedTree::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                if !top {
                    out.push('(');
                }
                let a = match axis {
                    SplitAxis::Horizontal => 'H',
                    SplitAxis::Vertical => 'V',
                };
                out.push_str(&format!("{a} {ratio:.3} "));
                first.write(false, out);
                out.push(' ');
                second.write(false, out);
                if !top {
                    out.push(')');
                }
            }
        }
    }

    pub(super) fn parse(text: &str) -> Option<SavedTree> {
        let spaced = text.replace('(', " ( ").replace(')', " ) ");
        let mut tokens = spaced.split_whitespace();
        let tree = Self::parse_node(&mut tokens, 0)?;
        tokens.next().is_none().then_some(tree)
    }

    fn parse_node<'a>(
        tokens: &mut impl Iterator<Item = &'a str>,
        depth: usize,
    ) -> Option<SavedTree> {
        // A real tree is a few panes deep; this bounds recursion on a corrupt file.
        if depth > 64 {
            return None;
        }
        match tokens.next()? {
            "(" => {
                let inner = Self::parse_node(tokens, depth + 1)?;
                (tokens.next()? == ")").then_some(inner)
            }
            "L" => Some(SavedTree::Leaf(tokens.next()?.parse().ok()?)),
            a @ ("H" | "V") => {
                let ratio: f32 = tokens.next()?.parse().ok()?;
                ratio.is_finite().then_some(())?;
                Some(SavedTree::Split {
                    axis: if a == "H" {
                        SplitAxis::Horizontal
                    } else {
                        SplitAxis::Vertical
                    },
                    ratio,
                    first: Box::new(Self::parse_node(tokens, depth + 1)?),
                    second: Box::new(Self::parse_node(tokens, depth + 1)?),
                })
            }
            _ => None,
        }
    }
}

impl SavedLayout {
    /// Drops empty panes, clamps `active`, and replaces a tree that does not hold every pane
    /// exactly once with a left-to-right chain.
    pub fn normalized(mut self) -> SavedLayout {
        // A window that can only be open once is kept where it first appears; shells may repeat.
        let mut seen = std::collections::HashSet::new();
        for pane in &mut self.panes {
            pane.retain(|w| matches!(w, Saved::Terminal(_)) || seen.insert(w.clone()));
        }
        let count = self.panes.len();
        let tree = self.tree.filter(|t| {
            let mut leaves = Vec::new();
            t.leaves(&mut leaves);
            leaves.sort_unstable();
            leaves.iter().copied().eq(0..count)
        });
        let mut map = Vec::with_capacity(count);
        let mut panes = Vec::new();
        for mut pane in self.panes {
            if pane.tabs.is_empty() {
                map.push(None);
                continue;
            }
            pane.active = pane.active.min(pane.tabs.len() - 1);
            map.push(Some(panes.len()));
            panes.push(pane);
        }
        let tree = tree
            .and_then(|t| t.remap(&map))
            .or_else(|| SavedTree::chain(0, panes.len()));
        let focused = map.get(self.focused).copied().flatten().unwrap_or(0);
        SavedLayout {
            panes,
            tree,
            focused,
        }
    }
}

/// The saved layout; a missing or unreadable file is empty. A file without the `v2` header is
/// the legacy flat list, read as one pane showing its last window.
pub fn load_layout(path: &Path) -> SavedLayout {
    let Ok(text) = std::fs::read_to_string(path) else {
        return SavedLayout::default();
    };
    if text.lines().next().map(str::trim) != Some("v2") {
        let tabs: Vec<Saved> = text.lines().filter_map(parse_tab).collect();
        let active = tabs.len().saturating_sub(1);
        return SavedLayout {
            panes: vec![SavedPane { tabs, active }],
            tree: Some(SavedTree::Leaf(0)),
            focused: 0,
        }
        .normalized();
    }
    let mut panes: Vec<SavedPane> = Vec::new();
    let mut tree = None;
    let mut focused = 0;
    for line in text.lines().skip(1) {
        if let Some(active) = line.strip_prefix("pane ") {
            panes.push(SavedPane {
                tabs: Vec::new(),
                active: active.trim().parse().unwrap_or(0),
            });
        } else if let Some(n) = line.strip_prefix("focus ") {
            focused = n.trim().parse().unwrap_or(0);
        } else if let Some(t) = line.strip_prefix("tree ") {
            tree = SavedTree::parse(t);
        } else if let (Some(tab), Some(pane)) = (parse_tab(line), panes.last_mut()) {
            pane.tabs.push(tab);
        }
    }
    SavedLayout {
        panes,
        tree,
        focused,
    }
    .normalized()
}

fn layout_text(layout: &SavedLayout) -> String {
    // Windows that cannot be written (a path with a line break) leave their pane; normalizing
    // afterwards keeps `active` and the tree consistent with what is on disk.
    let mut written = layout.clone();
    for pane in &mut written.panes {
        pane.retain(|w| tab_line(w).is_some());
    }
    let layout = written.normalized();
    let mut text = String::from("v2\n");
    for pane in &layout.panes {
        text.push_str(&format!("pane {}\n", pane.active));
        text.extend(pane.tabs.iter().filter_map(tab_line));
    }
    if layout.focused > 0 {
        text.push_str(&format!("focus {}\n", layout.focused));
    }
    if let Some(tree) = &layout.tree {
        text.push_str("tree ");
        tree.write(true, &mut text);
        text.push('\n');
    }
    text
}

#[cfg(test)]
pub fn save_layout(path: &Path, layout: &SavedLayout) -> std::io::Result<()> {
    write_layout(path, layout, &Labels::new())
}

fn write_layout(path: &Path, layout: &SavedLayout, labels: &Labels) -> std::io::Result<()> {
    let text = layout_text(layout) + &labels_text(labels);
    crate::workspace::editor::write_atomic(path, &text)
}

/// The newest layout not yet written, by file; see `PENDING`.
static PENDING_LAYOUTS: Mutex<Vec<(PathBuf, SavedLayout, Labels)>> = Mutex::new(Vec::new());

/// Writes `layout` on the blocking pool, newest last.
pub fn save_layout_later(
    rt: &tokio::runtime::Handle,
    path: PathBuf,
    layout: SavedLayout,
    labels: Labels,
) {
    {
        let mut pending = PENDING_LAYOUTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pending.retain(|(p, ..)| *p != path);
        pending.push((path, layout, labels));
    }
    rt.spawn_blocking(|| {
        let mut pending = PENDING_LAYOUTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (path, layout, labels) in pending.drain(..) {
            if let Err(e) = write_layout(&path, &layout, &labels) {
                tracing::warn!(error = %e, "could not save the window layout");
            }
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn uid_session() -> Saved {
        Saved::Session(SessionId(uuid::Uuid::new_v4()))
    }

    fn temp_file() -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("xade-wins-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        (dir.join("windows.txt"), dir)
    }

    fn pane(tabs: Vec<Saved>, active: usize) -> SavedPane {
        SavedPane { tabs, active }
    }

    fn node(axis: SplitAxis, ratio: f32, a: SavedTree, b: SavedTree) -> SavedTree {
        SavedTree::Split {
            axis,
            ratio,
            first: Box::new(a),
            second: Box::new(b),
        }
    }

    #[test]
    fn layout_v2_round_trips_nested_splits_and_active_tabs() {
        let (file, dir) = temp_file();
        let layout = SavedLayout {
            focused: 2,
            panes: vec![
                pane(
                    vec![uid_session(), Saved::File(PathBuf::from("/tmp/a b.rs"))],
                    1,
                ),
                pane(
                    vec![Saved::MultiSession(MultiSessionId(uuid::Uuid::new_v4()))],
                    0,
                ),
                pane(vec![uid_session(), uid_session(), uid_session()], 2),
            ],
            tree: Some(node(
                SplitAxis::Horizontal,
                0.5,
                SavedTree::Leaf(0),
                node(
                    SplitAxis::Vertical,
                    0.7,
                    SavedTree::Leaf(1),
                    SavedTree::Leaf(2),
                ),
            )),
        };
        save_layout(&file, &layout).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("v2\npane 1\n"), "{text}");
        assert!(
            text.contains("tree H 0.500 (L 0) (V 0.700 (L 1) (L 2))\n"),
            "{text}"
        );
        assert_eq!(load_layout(&file), layout);
        let single = SavedLayout {
            focused: 0,
            panes: vec![pane(vec![uid_session()], 0)],
            tree: Some(SavedTree::Leaf(0)),
        };
        save_layout(&file, &single).unwrap();
        assert_eq!(load_layout(&file), single);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changes_review_round_trips_and_the_old_tokens_still_restore_it() {
        let (file, dir) = temp_file();
        let layout = SavedLayout {
            focused: 0,
            panes: vec![pane(vec![Saved::Git, Saved::ChangesReview], 1)],
            tree: Some(SavedTree::Leaf(0)),
        };
        save_layout(&file, &layout).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("git\nchanges_review\n"), "{text}");
        assert_eq!(load_layout(&file), layout);
        // Layouts saved under the older names still restore the window.
        for old in ["blast_radius", "pr_reviewer"] {
            std::fs::write(&file, format!("{old}\ngit\n")).unwrap();
            assert_eq!(
                load_layout(&file).panes[0].tabs,
                vec![Saved::ChangesReview, Saved::Git]
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminals_database_usage_and_git_round_trip_even_twice_in_one_folder() {
        let (file, dir) = temp_file();
        let layout = SavedLayout {
            focused: 0,
            panes: vec![
                pane(
                    vec![
                        Saved::Terminal(PathBuf::from("/tmp/a b")),
                        Saved::Terminal(PathBuf::from("/tmp/a b")),
                        uid_session(),
                    ],
                    1,
                ),
                pane(vec![Saved::Database, Saved::Usage, Saved::Git], 2),
            ],
            tree: Some(node(
                SplitAxis::Vertical,
                0.4,
                SavedTree::Leaf(0),
                SavedTree::Leaf(1),
            )),
        };
        save_layout(&file, &layout).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("terminal /tmp/a b\nterminal /tmp/a b\n"),
            "{text}"
        );
        assert!(text.contains("database\nusage\ngit\n"), "{text}");
        assert_eq!(load_layout(&file), layout);
        // A folder with a line break is left out, like a file.
        let broken = SavedLayout {
            focused: 0,
            panes: vec![pane(
                vec![Saved::Terminal(PathBuf::from("/a\nb")), Saved::Git],
                0,
            )],
            tree: Some(SavedTree::Leaf(0)),
        };
        save_layout(&file, &broken).unwrap();
        assert_eq!(load_layout(&file).panes[0].tabs, vec![Saved::Git]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_window_that_can_open_once_is_kept_where_it_first_appears() {
        let (file, dir) = temp_file();
        let s = uid_session();
        let shell = Saved::Terminal(PathBuf::from("/tmp"));
        let layout = SavedLayout {
            focused: 0,
            panes: vec![
                pane(vec![Saved::Database, shell.clone(), s.clone()], 2),
                pane(vec![Saved::Database, s.clone(), shell.clone()], 1),
                pane(vec![Saved::Git, Saved::Git], 1),
            ],
            tree: None,
        };
        std::fs::write(&file, layout_text(&layout)).unwrap();
        let loaded = load_layout(&file);
        assert_eq!(loaded.panes.len(), 3);
        assert_eq!(
            loaded.panes[0].tabs,
            vec![Saved::Database, shell.clone(), s]
        );
        assert_eq!(loaded.panes[0].active, 2);
        assert_eq!(loaded.panes[1].tabs, vec![shell]);
        assert_eq!(loaded.panes[1].active, 0);
        assert_eq!(loaded.panes[2].tabs, vec![Saved::Git]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_reads_a_missing_file_as_empty() {
        let (file, dir) = temp_file();
        assert_eq!(load_layout(&file), SavedLayout::default());
        std::fs::write(&file, "").unwrap();
        assert_eq!(load_layout(&file), SavedLayout::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_flat_file_becomes_one_pane_showing_the_last_window() {
        let (file, dir) = temp_file();
        let id = uuid::Uuid::new_v4();
        std::fs::write(
            &file,
            format!("session {id}\ngarbage\nfile /x y\nmulti nope\n"),
        )
        .unwrap();
        assert_eq!(
            load_layout(&file),
            SavedLayout {
                focused: 0,
                panes: vec![pane(
                    vec![
                        Saved::Session(SessionId(id)),
                        Saved::File(PathBuf::from("/x y"))
                    ],
                    1
                )],
                tree: Some(SavedTree::Leaf(0)),
            }
        );
        std::fs::write(&file, "garbage\nnothing here\n").unwrap();
        assert_eq!(load_layout(&file), SavedLayout::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_replaces_a_corrupt_or_mismatched_tree_with_a_chain() {
        let (file, dir) = temp_file();
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let c = uuid::Uuid::new_v4();
        let body = format!("v2\npane 0\nsession {a}\npane 0\nsession {b}\npane 0\nsession {c}\n");
        let chain = SavedLayout {
            focused: 0,
            panes: vec![
                pane(vec![Saved::Session(SessionId(a))], 0),
                pane(vec![Saved::Session(SessionId(b))], 0),
                pane(vec![Saved::Session(SessionId(c))], 0),
            ],
            tree: Some(node(
                SplitAxis::Horizontal,
                1.0 / 3.0,
                SavedTree::Leaf(0),
                node(
                    SplitAxis::Horizontal,
                    0.5,
                    SavedTree::Leaf(1),
                    SavedTree::Leaf(2),
                ),
            )),
        };
        for tree in [
            "",
            "tree H 0.5 (L 0",
            "tree H nope (L 0) (L 1)",
            "tree X 0.5 (L 0) (L 1)",
            "tree H 0.5 (L 0) (L 1)",
            "tree H 0.5 (L 0) (H 0.5 (L 1) (L 1))",
            "tree H 0.5 (L 0) (H 0.5 (L 1) (L 9))",
            "tree H 0.5 (L 0) (H 0.5 (L 1) (L 2)) (L 2)",
            "tree",
        ] {
            std::fs::write(&file, format!("{body}{tree}\n")).unwrap();
            assert_eq!(load_layout(&file), chain, "{tree:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_drops_empty_panes_and_clamps_active() {
        let (file, dir) = temp_file();
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let text = format!(
            "v2\npane 0\nsession {a}\npane 5\npane 9\nsession {b}\nsession nope\ntree H 0.4 (L 0) (V 0.6 (L 1) (L 2))\n"
        );
        std::fs::write(&file, text).unwrap();
        assert_eq!(
            load_layout(&file),
            SavedLayout {
                focused: 0,
                panes: vec![
                    pane(vec![Saved::Session(SessionId(a))], 0),
                    pane(vec![Saved::Session(SessionId(b))], 0),
                ],
                tree: Some(node(
                    SplitAxis::Horizontal,
                    0.4,
                    SavedTree::Leaf(0),
                    SavedTree::Leaf(1)
                )),
            }
        );
        // Tabs before any pane line are ignored; a file of only empty panes is empty.
        std::fs::write(&file, format!("v2\nsession {a}\npane 0\n")).unwrap();
        assert_eq!(load_layout(&file), SavedLayout::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_save_skips_unwritable_paths_and_keeps_the_rest_consistent() {
        let (file, dir) = temp_file();
        let a = uuid::Uuid::new_v4();
        let layout = SavedLayout {
            focused: 0,
            panes: vec![
                pane(
                    vec![
                        Saved::File(PathBuf::from("/bad\nname")),
                        Saved::Session(SessionId(a)),
                    ],
                    1,
                ),
                pane(vec![Saved::File(PathBuf::from("/only\nbad"))], 0),
            ],
            tree: Some(node(
                SplitAxis::Horizontal,
                0.5,
                SavedTree::Leaf(0),
                SavedTree::Leaf(1),
            )),
        };
        save_layout(&file, &layout).unwrap();
        assert_eq!(
            load_layout(&file),
            SavedLayout {
                focused: 0,
                panes: vec![pane(vec![Saved::Session(SessionId(a))], 0)],
                tree: Some(SavedTree::Leaf(0)),
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_tree_parser_rejects_runaway_nesting() {
        let deep = format!("{}L 0{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(SavedTree::parse(&deep), None);
        assert_eq!(SavedTree::parse("L 0"), Some(SavedTree::Leaf(0)));
        assert_eq!(SavedTree::parse("(L 0)"), Some(SavedTree::Leaf(0)));
        assert_eq!(SavedTree::parse("L 0 L 1"), None);
    }
}
