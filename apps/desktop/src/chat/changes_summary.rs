//! The per-turn "files changed" card and the pure code behind it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{Align, Layout, RichText};
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role};

use crate::settings::theme;
use crate::workspace::diff::model::{is_code_change, DiffData};

/// One file edited during a turn, summed over its successful calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub added: usize,
    pub removed: usize,
    /// `tool_use_id`s of the edits, in order.
    pub calls: Vec<String>,
    /// Another session may also have changed it.
    pub shared: bool,
}

impl From<&crate::chat::turn_files::TurnFile> for FileChange {
    /// No calls: the diff comes from the file's two versions, not from edit tool calls.
    fn from(f: &crate::chat::turn_files::TurnFile) -> Self {
        FileChange {
            path: f.path.clone(),
            added: f.added,
            removed: f.removed,
            calls: Vec::new(),
            shared: f.owner == xade_runtime::write_ledger::Owner::Shared,
        }
    }
}

/// Files changed by the successful code-change calls of `turn`.
pub fn turn_changes(turn: &[Message], cwd: &Path) -> Vec<FileChange> {
    let results: HashMap<&str, &Message> = turn
        .iter()
        .filter(|m| m.role == Role::ToolResult)
        .filter_map(|m| Some((m.tool_use_id.as_deref()?, m)))
        .collect();
    let mut files: Vec<FileChange> = Vec::new();
    for call in turn.iter().filter(|m| m.role == Role::ToolCall) {
        let (Some(tool), Some(id)) = (call.tool_name.as_deref(), call.tool_use_id.as_deref())
        else {
            continue;
        };
        let Some(result) = results.get(id).filter(|r| !r.is_error) else {
            continue;
        };
        if !is_code_change(tool) {
            continue;
        }
        let Some(d) = DiffData::build_offline(
            tool,
            call.tool_payload_json.as_deref().unwrap_or_default(),
            result.tool_payload_json.as_deref(),
            cwd,
        ) else {
            continue;
        };
        // Edits elsewhere (scratch files, another project) are not this workspace's changes; the
        // approval card still shows them while they await a decision.
        if !crate::workspace::scope::in_workspace(&d.path, cwd) {
            continue;
        }
        match files.iter_mut().find(|f| f.path == d.path) {
            Some(f) => {
                f.added += d.added;
                f.removed += d.removed;
                f.calls.push(id.to_string());
            }
            None => files.push(FileChange {
                path: d.path,
                added: d.added,
                removed: d.removed,
                calls: vec![id.to_string()],
                shared: false,
            }),
        }
    }
    files
}

/// Per-turn results, keyed by the turn's last message id and checked against its length.
#[derive(Default)]
pub struct ChangesCache(HashMap<Uuid, (usize, Vec<FileChange>)>);

impl ChangesCache {
    /// The changes of a finished `turn`, computed once.
    pub fn get(&mut self, turn: &[Message], cwd: &Path) -> &[FileChange] {
        let Some(last) = turn.last() else { return &[] };
        let entry = self.0.entry(last.id).or_default();
        if entry.0 != turn.len() {
            *entry = (turn.len(), turn_changes(turn, cwd));
        }
        &entry.1
    }
}

fn counts(ui: &mut egui::Ui, added: usize, removed: usize) {
    // Right-to-left, so the removed count goes first.
    ui.label(RichText::new(format!("\u{2212}{removed}")).color(theme::danger()));
    ui.label(RichText::new(format!("+{added}")).color(theme::ok()));
}

/// Where a card's list came from, which sets how it words itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// The turn's edit tool calls.
    Edits,
    /// The working tree before and after the turn.
    Tree,
}

/// What the user did on a card.
#[derive(Default)]
pub struct CardOut {
    /// The index of the file row clicked.
    pub file: Option<usize>,
    /// The provider chosen in the review menu.
    pub review: Option<ProviderId>,
}

/// Draws the card, collapsed to its summary line until clicked (`id` keeps that per turn), with a
/// review menu at the end of the summary line offering `reviewers` (none: no button).
pub fn show_with_review(
    ui: &mut egui::Ui,
    id: Uuid,
    cwd: &Path,
    files: &[FileChange],
    source: Source,
    reviewers: &[(ProviderId, &'static str)],
) -> CardOut {
    let t = &crate::i18n::t().chat;
    let mut clicked = None;
    let mut review = None;
    egui::Frame::new()
        .fill(theme::glass(theme::bg_terminal()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                egui::Id::unique(("changes_card", id)),
                false,
            );
            ui.horizontal(|ui| {
                state.show_toggle_button(ui, egui::collapsing_header::paint_default_icon);
                let text = match source {
                    Source::Edits => (t.changes_edits)(files.len()),
                    Source::Tree => (t.changes_tree)(files.len()),
                };
                let title =
                    egui::Label::new(RichText::new(text).strong()).sense(egui::Sense::click());
                if ui
                    .add(title)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    state.toggle(ui);
                }
                let (added, removed) = files
                    .iter()
                    .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
                ui.label(RichText::new(format!("+{added}")).color(theme::ok()));
                ui.label(RichText::new(format!("\u{2212}{removed}")).color(theme::danger()));
                if !reviewers.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        review = review_menu(ui, reviewers);
                    });
                }
            });
            state.show_body_unindented(ui, |ui| {
                for (i, f) in files.iter().enumerate() {
                    let rel = f.path.strip_prefix(cwd).unwrap_or(&f.path);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            counts(ui, f.added, f.removed);
                            if f.shared {
                                ui.weak(t.changes_shared)
                                    .on_hover_text(t.changes_shared_tip);
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let name =
                                    RichText::new(rel.display().to_string()).color(theme::accent());
                                let row = ui.add(egui::Button::new(name).frame(false).truncate());
                                if row.clicked() {
                                    clicked = Some(i);
                                }
                            });
                        });
                    });
                }
            });
            state.store(ui.ctx());
        });
    CardOut {
        file: clicked,
        review,
    }
}

/// The card's review button: a menu of the providers that can review the changes.
fn review_menu(ui: &mut egui::Ui, reviewers: &[(ProviderId, &'static str)]) -> Option<ProviderId> {
    let mut chosen = None;
    let button = crate::ui::controls::icon_button(ui, crate::ui::icons::DIFF_REVIEW);
    let resp = egui::containers::menu::MenuButton::from_button(button)
        .ui(ui, |ui| {
            chosen = crate::windows::session::review_targets_menu(ui, reviewers.iter().copied());
        })
        .0;
    crate::ui::controls::paint_button_glyph(ui, &resp, crate::ui::icons::DIFF_REVIEW);
    resp.on_hover_text(crate::i18n::t().chat.changes_review_tip);
    chosen
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use time::OffsetDateTime;
    use xade_core::SessionId;

    fn msg(role: Role, tool: Option<(&str, &str)>, payload: Option<&str>, err: bool) -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id: SessionId::new(),
            seq: 0,
            role,
            content_text: String::new(),
            thinking_text: None,
            tool_name: tool.map(|t| t.0.to_string()),
            tool_use_id: tool.map(|t| t.1.to_string()),
            tool_payload_json: payload.map(str::to_string),
            is_error: err,
            created_at: OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
        }
    }

    /// An Edit call (a -> b, c) with a matching result, failed or not.
    fn edit(id: &str, file: &str, err: bool) -> [Message; 2] {
        let input = format!(r#"{{"file_path":"{file}","old_string":"a","new_string":"b\nc"}}"#);
        [
            msg(Role::ToolCall, Some(("Edit", id)), Some(&input), false),
            msg(Role::ToolResult, Some(("Edit", id)), Some("{}"), err),
        ]
    }

    fn turn(edits: &[[Message; 2]]) -> Vec<Message> {
        let mut t = vec![msg(Role::User, None, None, false)];
        t.extend(edits.iter().flatten().cloned());
        t.push(msg(Role::Assistant, None, None, false));
        t
    }

    #[test]
    fn one_file_is_listed() {
        let t = turn(&[edit("1", "/w/a.rs", false)]);
        assert_eq!(turn_changes(&t, Path::new("/w")).len(), 1);
    }

    #[test]
    fn two_files_are_listed_with_counts() {
        let t = turn(&[edit("1", "/w/a.rs", false), edit("2", "src/b.rs", false)]);
        let files = turn_changes(&t, Path::new("/w"));
        let got: Vec<_> = files
            .iter()
            .map(|f| (f.path.clone(), f.added, f.removed))
            .collect();
        assert_eq!(
            got,
            [
                (PathBuf::from("/w/a.rs"), 2, 1),
                (PathBuf::from("/w/src/b.rs"), 2, 1)
            ]
        );
    }

    #[test]
    fn edits_outside_the_workspace_are_left_out() {
        let t = turn(&[
            edit("1", "/w/a.rs", false),
            edit("2", "/private/tmp/claude-1/scratchpad/notes.md", false),
            edit("3", "/other/b.rs", false),
            edit("4", "/w/../other/c.rs", false),
            edit("5", "src/d.rs", false),
        ]);
        let got: Vec<_> = turn_changes(&t, Path::new("/w"))
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(
            got,
            [PathBuf::from("/w/a.rs"), PathBuf::from("/w/src/d.rs")]
        );
    }

    #[test]
    fn the_same_file_twice_is_merged() {
        let t = turn(&[
            edit("1", "/w/a.rs", false),
            edit("2", "/w/b.rs", false),
            edit("3", "/w/a.rs", false),
        ]);
        let files = turn_changes(&t, Path::new("/w"));
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].calls, ["1", "3"]);
        assert_eq!((files[0].added, files[0].removed), (4, 2));
    }

    #[test]
    fn failed_and_unfinished_calls_are_excluded() {
        let mut t = turn(&[edit("1", "/w/a.rs", false), edit("2", "/w/b.rs", true)]);
        assert_eq!(turn_changes(&t, Path::new("/w")).len(), 1);
        let [call, _] = edit("3", "/w/c.rs", false);
        t.insert(1, call);
        assert_eq!(turn_changes(&t, Path::new("/w")).len(), 1);
    }

    #[test]
    fn the_cache_recomputes_only_when_the_turn_changes() {
        let mut t = turn(&[edit("1", "/w/a.rs", false)]);
        let mut cache = ChangesCache::default();
        assert_eq!(cache.get(&t, Path::new("/w")).len(), 1);
        // Same last message id but a longer turn: recomputed.
        let last = t.pop().unwrap();
        t.extend(edit("2", "/w/b.rs", false));
        t.push(last);
        assert_eq!(cache.get(&t, Path::new("/w")).len(), 2);
    }

    /// Every text the card draws for `source`.
    fn card_texts(source: Source) -> String {
        let files = ["a.rs", "b.rs"].map(|n| FileChange {
            path: PathBuf::from(format!("/w/{n}")),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            shared: false,
        });
        card_texts_of(&files, source)
    }

    fn card_texts_of(files: &[FileChange], source: Source) -> String {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_with_review(ui, Uuid::nil(), Path::new("/w"), files, source, &[]);
        });
        out.textures_delta.clear();
        fn walk(s: &egui::Shape, t: &mut Vec<String>) {
            match s {
                egui::Shape::Text(x) => t.push(x.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        texts.join("|")
    }

    #[test]
    fn the_card_says_where_its_list_came_from() {
        let edits = card_texts(Source::Edits);
        assert!(
            edits.contains("2 files changed") && !edits.contains("working tree"),
            "{edits}"
        );
        let tree = card_texts(Source::Tree);
        assert!(
            tree.contains("2 files changed in the working tree"),
            "{tree}"
        );
        assert!(!tree.contains("Another session"), "{tree}");
    }

    #[test]
    fn a_shared_file_change_comes_from_a_shared_owner() {
        use crate::chat::turn_files::TurnFile;
        use xade_runtime::write_ledger::Owner;

        let file = |owner| TurnFile {
            owner,
            ..Default::default()
        };
        assert!(!FileChange::from(&file(Owner::Own)).shared);
        assert!(!FileChange::from(&file(Owner::Other)).shared);
        assert!(FileChange::from(&file(Owner::Shared)).shared);
    }
}
