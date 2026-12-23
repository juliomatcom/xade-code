//! The per-turn "files changed" card and the pure code behind it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{Align, Layout, RichText};
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role};

use crate::settings::theme;
use crate::ui::{controls, icons};
use crate::workspace::diff::model::{is_code_change, DiffData};

/// One file edited during a turn, summed over its successful calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub added: usize,
    pub removed: usize,
    /// `tool_use_id`s of the edits, in order.
    pub calls: Vec<String>,
}

impl From<&crate::chat::turn_files::TurnFile> for FileChange {
    /// No calls: the diff comes from the file's two versions, not from edit tool calls.
    fn from(f: &crate::chat::turn_files::TurnFile) -> Self {
        FileChange {
            path: f.path.clone(),
            added: f.added,
            removed: f.removed,
            calls: Vec::new(),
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

const VISIBLE_ROWS: usize = 5;

fn added_color(added: usize) -> egui::Color32 {
    if added == 0 {
        theme::text_muted()
    } else {
        theme::ok()
    }
}

fn removed_color(removed: usize) -> egui::Color32 {
    if removed == 0 {
        theme::text_muted()
    } else {
        theme::danger()
    }
}

fn counts(ui: &mut egui::Ui, added: usize, removed: usize) {
    // Right-to-left, so the removed count goes first.
    ui.label(RichText::new(format!("\u{2212}{removed}")).color(removed_color(removed)));
    ui.label(RichText::new(format!("+{added}")).color(added_color(added)));
}

/// Where a card's list came from, which sets how it words itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// The turn's edit tool calls.
    Edits,
    /// The working tree before and after the turn.
    Tree,
}

/// What the review control shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewState<'a> {
    Idle,
    Running {
        provider: ProviderId,
        name: &'a str,
    },
    Done {
        name: &'a str,
        message: Uuid,
        stale: bool,
    },
}

/// What a review control asked for.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct ReviewControl {
    /// The provider chosen in the review menu.
    pub review: Option<ProviderId>,
    /// Scroll to the finished review message.
    pub scroll_to: Option<Uuid>,
}

/// What the user did on a card.
#[derive(Default)]
pub struct CardOut {
    /// The index of the file row clicked.
    pub file: Option<usize>,
    /// The provider chosen in the review menu.
    pub review: Option<ProviderId>,
    /// The finished review message to scroll to.
    pub scroll_to: Option<Uuid>,
}

fn source_title(files: usize, source: Source) -> String {
    let t = &crate::i18n::t().chat;
    match source {
        Source::Edits => (t.changes_edits)(files),
        Source::Tree => (t.changes_tree)(files),
    }
}

/// Height of the collapsed summary row; also used by the transcript height estimate.
pub const SUMMARY_ROW_HEIGHT: f32 = 24.0;

fn open_id(id: Uuid) -> egui::Id {
    egui::Id::unique(("changes_open", id))
}

/// Whether the card with message id `id` is expanded; a new card starts closed.
pub fn is_expanded(ctx: &egui::Context, id: Uuid) -> bool {
    ctx.data(|d| d.get_temp::<bool>(open_id(id)).unwrap_or(false))
}

fn set_expanded(ctx: &egui::Context, id: Uuid, open: bool) {
    ctx.data_mut(|d| d.insert_temp(open_id(id), open));
}

/// The collapsed summary line: chevron and title left, totals right, then the review icons at
/// the right end. The title/totals area is one clickable, keyboard-focusable toggle; the review
/// icons are separate targets.
struct SummaryOut {
    toggled: bool,
    review: Option<ProviderId>,
    scroll_to: Option<Uuid>,
}

const REVIEW_ICON_GAP: f32 = 4.0;
const REVIEW_ROW_GAP: f32 = 6.0;

fn review_check_color(stale: bool) -> egui::Color32 {
    if stale {
        theme::warn()
    } else {
        theme::text()
    }
}

fn review_icon_width(
    ui: &egui::Ui,
    state: ReviewState<'_>,
    reviewers: &[(ProviderId, &'static str)],
) -> f32 {
    match state {
        ReviewState::Idle if reviewers.is_empty() => 0.0,
        ReviewState::Idle => controls::icon_button_size(ui, icons::CHANGES_REVIEW).x,
        ReviewState::Running { .. } => controls::icon_button_size(ui, icons::CHANGES_REVIEW).x,
        ReviewState::Done { .. } => {
            let check = controls::icon_button_size(ui, icons::APPROVE).x;
            if reviewers.is_empty() {
                check
            } else {
                check + REVIEW_ICON_GAP + controls::icon_button_size(ui, icons::CHANGES_REVIEW).x
            }
        }
    }
}

fn review_menu_icon(
    ui: &mut egui::Ui,
    reviewers: &[(ProviderId, &'static str)],
    out: &mut ReviewControl,
    label: &str,
) {
    let button = controls::icon_button(ui, icons::CHANGES_REVIEW);
    let resp = egui::containers::menu::MenuButton::from_button(button)
        .ui(ui, |ui| {
            out.review =
                crate::windows::session::review_targets_menu(ui, reviewers.iter().copied());
        })
        .0;
    controls::paint_button_glyph(ui, &resp, icons::CHANGES_REVIEW);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_text(label);
}

fn review_icons(
    ui: &mut egui::Ui,
    state: ReviewState<'_>,
    reviewers: &[(ProviderId, &'static str)],
) -> ReviewControl {
    let t = &crate::i18n::t().chat;
    let mut out = ReviewControl::default();
    match state {
        ReviewState::Idle => {
            if !reviewers.is_empty() {
                review_menu_icon(ui, reviewers, &mut out, t.result_review_with);
            }
        }
        ReviewState::Running { provider, name } => {
            let label = (t.result_review_running)(name);
            let button = controls::icon_button(ui, icons::CHANGES_REVIEW);
            let resp = ui.add_enabled(false, button);
            let logo = egui::Rect::from_center_size(resp.rect.center(), egui::vec2(17.0, 17.0));
            if let Some(icon) = crate::chat::conversation::cli_symbol(ui.ctx(), provider) {
                egui::Image::new(&icon)
                    .fit_to_exact_size(logo.size())
                    .paint_at(ui, logo);
            } else {
                let size = egui::TextStyle::Button.resolve(ui.style()).size;
                controls::paint_centered_glyph(
                    ui,
                    resp.rect,
                    icons::CHANGES_REVIEW,
                    size,
                    theme::text_ignored(),
                );
            }
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, false, &label));
            resp.on_disabled_hover_text(&label);
        }
        ReviewState::Done {
            name,
            message,
            stale,
        } => {
            if !reviewers.is_empty() {
                review_menu_icon(ui, reviewers, &mut out, t.result_review_again);
            }
            let label = if stale {
                (t.result_reviewed_stale)(name)
            } else {
                (t.result_reviewed_by)(name)
            };
            let resp = ui.add(controls::icon_button(ui, icons::APPROVE));
            let size = egui::TextStyle::Button.resolve(ui.style()).size;
            controls::paint_centered_glyph(
                ui,
                resp.rect,
                icons::APPROVE,
                size,
                review_check_color(stale),
            );
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            let clicked = resp.clicked();
            if clicked {
                out.scroll_to = Some(message);
            }
            resp.on_hover_text(&label);
        }
    }
    out
}

fn summary_row(
    ui: &mut egui::Ui,
    id: Uuid,
    files: &[FileChange],
    source: Source,
    open: bool,
    state: ReviewState<'_>,
    reviewers: &[(ProviderId, &'static str)],
) -> SummaryOut {
    let title = source_title(files.len(), source);
    let (added, removed) = files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
    let width = ui.available_width();
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, SUMMARY_ROW_HEIGHT), egui::Sense::hover());
    let radius = egui::CornerRadius::same(theme::CHIP_RADIUS);
    let hovered = ui.rect_contains_pointer(rect);
    let pressed = hovered && ui.input(|i| i.pointer.primary_down());
    if hovered {
        let fill = if pressed {
            theme::active_fill()
        } else {
            theme::glass(theme::bg_hover())
        };
        ui.painter().rect_filled(rect, radius, fill);
    }
    let review_width = review_icon_width(ui, state, reviewers);
    let row_gap = if review_width > 0.0 {
        REVIEW_ROW_GAP
    } else {
        0.0
    };
    let content_right = (rect.right() - review_width - row_gap).max(rect.left());
    let content_rect = egui::Rect::from_min_max(rect.min, egui::pos2(content_right, rect.bottom()));
    let toggle_right = (rect.right() - review_width).max(rect.left());
    let toggle_rect = egui::Rect::from_min_max(rect.min, egui::pos2(toggle_right, rect.bottom()));
    let review_rect = egui::Rect::from_min_max(egui::pos2(toggle_right, rect.top()), rect.max);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(content_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.style_mut().interaction.selectable_labels = false;
    egui::Sides::new()
        .height(SUMMARY_ROW_HEIGHT)
        .shrink_left()
        .truncate()
        .show(
            &mut child,
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let chevron = if open {
                    icons::EXPANDED
                } else {
                    icons::COLLAPSED
                };
                ui.label(RichText::new(chevron).color(theme::text_muted()));
                ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
            },
            |ui| {
                counts(ui, added, removed);
            },
        );
    let response = ui.interact(
        toggle_rect,
        egui::Id::unique(("changes_summary_row", id)),
        egui::Sense::click(),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    let keyboard = response.has_focus()
        && ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    let toggled = response.clicked() || keyboard;
    if toggled {
        response.request_focus();
    }
    let mut review = None;
    let mut scroll_to = None;
    if review_width > 0.0 {
        let mut review_child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(review_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        review_child.spacing_mut().item_spacing.x = REVIEW_ICON_GAP;
        let control = review_icons(&mut review_child, state, reviewers);
        review = control.review;
        scroll_to = control.scroll_to;
    }
    SummaryOut {
        toggled,
        review,
        scroll_to,
    }
}

fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, theme::text())
        .size()
        .x
}

fn middle_truncate(text: &str, max_width: f32, measure: &dyn Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_string();
    }
    let ellipsis = "\u{2026}";
    if measure(ellipsis) >= max_width {
        return ellipsis.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (1..chars.len()).rev() {
        let front = keep / 2;
        let back = keep - front;
        let mut candidate = String::new();
        candidate.extend(&chars[..front]);
        candidate.push_str(ellipsis);
        candidate.extend(&chars[chars.len() - back..]);
        if measure(&candidate) <= max_width {
            return candidate;
        }
    }
    ellipsis.to_string()
}

fn path_job(ui: &egui::Ui, rel: &Path, max_width: f32) -> egui::text::LayoutJob {
    let text = rel.to_string_lossy();
    let (folder, name) = match text.rsplit_once('/') {
        Some((folder, name)) => (folder, name),
        None => ("", text.as_ref()),
    };
    let font = egui::TextStyle::Button.resolve(ui.style());
    let measure = |part: &str| text_width(ui, part);
    let mut job = egui::text::LayoutJob::default();
    let format = |color: egui::Color32| egui::TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };
    let name_width = measure(name);
    let mut added_name = false;
    if name_width > max_width {
        job.append(
            &middle_truncate(name, max_width, &measure),
            0.0,
            format(theme::text()),
        );
        added_name = true;
    } else if !folder.is_empty() {
        let avail = (max_width - name_width).max(0.0);
        let full = format!("{folder}/");
        let slash = "/";
        let folder_text = if measure(&full) <= avail {
            Some(full)
        } else if avail >= measure(&format!("\u{2026}{slash}")) {
            let slash_width = measure(slash);
            let shortened = middle_truncate(folder, (avail - slash_width).max(0.0), &measure);
            Some(format!("{shortened}{slash}"))
        } else {
            None
        };
        if let Some(folder_text) = folder_text {
            job.append(&folder_text, 0.0, format(theme::text_muted()));
        }
    }
    if !added_name {
        job.append(name, 0.0, format(theme::text()));
    }
    job.wrap.max_width = f32::INFINITY;
    job
}

fn file_row(
    ui: &mut egui::Ui,
    index: usize,
    cwd: &Path,
    file: &FileChange,
    right_inset: f32,
) -> Option<usize> {
    let rel = file.path.strip_prefix(cwd).unwrap_or(&file.path);
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if right_inset > 0.0 {
                ui.add_space(right_inset);
            }
            counts(ui, file.added, file.removed);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let width = ui.available_width();
                let job = path_job(ui, rel, width);
                let row = ui.add(egui::Button::new(job).frame(false));
                if row.clicked() {
                    clicked = true;
                }
            });
        });
    });
    clicked.then_some(index)
}

fn file_rows(
    ui: &mut egui::Ui,
    id: Uuid,
    cwd: &Path,
    files: &[FileChange],
    right_inset: f32,
) -> Option<usize> {
    let t = &crate::i18n::t().chat;
    let show_all_id = egui::Id::unique(("changes_rows_all", id));
    let mut show_all = ui
        .data(|d| d.get_temp::<bool>(show_all_id))
        .unwrap_or(false);
    let shown = if show_all {
        files.len()
    } else {
        files.len().min(VISIBLE_ROWS)
    };
    let mut clicked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        for (i, f) in files.iter().take(shown).enumerate() {
            if let Some(index) = file_row(ui, i, cwd, f, right_inset) {
                clicked = Some(index);
            }
        }
        if !show_all && files.len() > VISIBLE_ROWS {
            let remaining = files.len() - VISIBLE_ROWS;
            let more = egui::Button::new(
                RichText::new((t.result_show_more)(remaining)).color(theme::text_muted()),
            )
            .frame(false);
            if ui.add(more).clicked() {
                show_all = true;
                ui.data_mut(|d| d.insert_temp(show_all_id, true));
            }
        }
    });
    clicked
}

/// The result card's frameless file list: one collapsed summary row (5 rows then Show more
/// when open). Starts closed per card and remembers open/closed in egui memory.
pub fn body(
    ui: &mut egui::Ui,
    id: Uuid,
    cwd: &Path,
    files: &[FileChange],
    source: Source,
) -> CardOut {
    body_with_review(ui, id, cwd, files, source, ReviewState::Idle, &[])
}

/// The file list with a review control at the right end of its summary row.
pub fn body_with_review(
    ui: &mut egui::Ui,
    id: Uuid,
    cwd: &Path,
    files: &[FileChange],
    source: Source,
    review: ReviewState<'_>,
    reviewers: &[(ProviderId, &'static str)],
) -> CardOut {
    ui.set_width(ui.available_width());
    let mut open = is_expanded(ui.ctx(), id);
    let out = summary_row(ui, id, files, source, open, review, reviewers);
    if out.toggled {
        open = !open;
        set_expanded(ui.ctx(), id, open);
    }
    let file = if open {
        ui.add_space(4.0);
        let review_width = review_icon_width(ui, review, reviewers);
        let inset = if review_width > 0.0 {
            review_width + REVIEW_ROW_GAP
        } else {
            0.0
        };
        file_rows(ui, id, cwd, files, inset)
    } else {
        None
    };
    CardOut {
        file,
        review: out.review,
        scroll_to: out.scroll_to,
    }
}

/// Draws the framed, collapsible card used for older docs/framed turns, with its review icon at
/// the end of the summary line.
pub fn show_with_review(
    ui: &mut egui::Ui,
    id: Uuid,
    cwd: &Path,
    files: &[FileChange],
    source: Source,
    reviewers: &[(ProviderId, &'static str)],
) -> CardOut {
    egui::Frame::new()
        .fill(theme::glass(theme::bg_terminal()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body_with_review(ui, id, cwd, files, source, ReviewState::Idle, reviewers)
        })
        .inner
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
        });
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_with_review(ui, Uuid::nil(), Path::new("/w"), &files, source, &[]);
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
        assert!(
            !edits.contains("a.rs") && !edits.contains("b.rs"),
            "framed summary also starts collapsed: {edits}"
        );
        let tree = card_texts(Source::Tree);
        assert!(
            tree.contains("2 files changed in the working tree"),
            "{tree}"
        );
        assert!(!tree.contains("Another session"), "{tree}");
    }

    fn body_texts(files: &[FileChange]) -> String {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 800.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            body(ui, Uuid::nil(), Path::new("/w"), files, Source::Edits);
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

    fn file(name: &str, added: usize, removed: usize) -> FileChange {
        FileChange {
            path: PathBuf::from(format!("/w/{name}")),
            added,
            removed,
            calls: Vec::new(),
        }
    }

    struct BodyState {
        id: Uuid,
        files: Vec<FileChange>,
        file: Option<usize>,
    }

    fn body_harness(
        files: Vec<FileChange>,
        width: f32,
    ) -> egui_kittest::Harness<'static, BodyState> {
        let state = BodyState {
            id: Uuid::new_v4(),
            files,
            file: None,
        };
        let mut harness = egui_kittest::Harness::builder()
            .with_size([width, 600.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui_state(
                |ui, st: &mut BodyState| {
                    let out = body(ui, st.id, Path::new("/w"), &st.files, Source::Edits);
                    st.file = out.file;
                },
                state,
            );
        harness.run_steps(2);
        harness
    }

    #[test]
    fn the_frameless_body_starts_collapsed_with_zero_one_and_six_files() {
        let zero = body_texts(&[]);
        assert!(zero.contains("0 files changed"), "{zero}");
        assert!(zero.contains("+0") && zero.contains("\u{2212}0"), "{zero}");
        let one = body_texts(&[file("a.rs", 2, 1)]);
        assert!(one.contains("1 file changed"), "{one}");
        assert!(one.contains("+2") && one.contains("\u{2212}1"), "{one}");
        assert!(!one.contains("a.rs"), "file rows start collapsed: {one}");
        let six: Vec<_> = (1..=6).map(|i| file(&format!("f{i}.rs"), 1, 0)).collect();
        let six = body_texts(&six);
        assert!(six.contains("6 files changed"), "{six}");
        assert!(six.contains("+6") && six.contains("\u{2212}0"), "{six}");
        for i in 1..=6 {
            assert!(!six.contains(&format!("f{i}.rs")), "{six}");
        }
        assert!(!six.contains("Show 1 more"), "{six}");
    }

    #[test]
    fn clicking_the_summary_row_expands_and_collapses_and_remembers_per_card() {
        use egui_kittest::kittest::Queryable;
        let six: Vec<_> = (1..=6).map(|i| file(&format!("f{i}.rs"), 1, 0)).collect();
        let mut h = body_harness(six, 500.0);
        assert!(h.query_by_label_contains("6 files changed").is_some());
        assert!(h.query_by_label_contains("+6").is_some());
        assert!(h.query_by_label_contains("\u{2212}0").is_some());
        for i in 1..=6 {
            assert!(h.query_by_label_contains(&format!("f{i}.rs")).is_none());
        }
        let first = h.state().id;
        h.get_by_label_contains("6 files changed").click();
        h.run_steps(2);
        for i in 1..=5 {
            assert!(h.query_by_label_contains(&format!("f{i}.rs")).is_some());
        }
        assert!(h.query_by_label_contains("f6.rs").is_none());
        h.get_by_label_contains("Show 1 more").click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("f6.rs").is_some());

        // Another card starts closed; the first card remembers it is open.
        let second = Uuid::new_v4();
        h.state_mut().id = second;
        h.run_steps(2);
        assert!(h.query_by_label_contains("f1.rs").is_none());
        h.state_mut().id = first;
        h.run_steps(2);
        assert!(h.query_by_label_contains("f1.rs").is_some());

        h.get_by_label_contains("6 files changed").click();
        h.run_steps(2);
        for i in 1..=6 {
            assert!(h.query_by_label_contains(&format!("f{i}.rs")).is_none());
        }
        h.get_by_label_contains("6 files changed").click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("f1.rs").is_some());
    }

    #[test]
    fn one_file_also_starts_collapsed_and_expands_on_click() {
        use egui_kittest::kittest::Queryable;
        let mut h = body_harness(vec![file("a.rs", 2, 1)], 500.0);
        assert!(h.query_by_label_contains("1 file changed").is_some());
        assert!(h.query_by_label_contains("a.rs").is_none());
        h.get_by_label_contains("1 file changed").click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("a.rs").is_some());
        assert_eq!(h.state().file, None, "no file row clicked yet");
    }

    #[test]
    fn the_summary_row_takes_keyboard_focus_and_toggles_with_space() {
        use egui_kittest::kittest::Queryable;
        let mut h = body_harness(vec![file("a.rs", 2, 1)], 500.0);
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
        h.key_press(egui::Key::Space);
        h.run_steps(2);
        assert!(
            h.query_by_label_contains("a.rs").is_some(),
            "keyboard activation expands the row"
        );
        h.key_press(egui::Key::Space);
        h.run_steps(2);
        assert!(
            h.query_by_label_contains("a.rs").is_none(),
            "keyboard activation collapses it again"
        );
    }

    #[test]
    fn the_summary_totals_share_the_file_row_right_edge() {
        use egui_kittest::kittest::Queryable;
        let mut h = body_harness(vec![file("a.rs", 2, 1), file("b.rs", 2, 1)], 500.0);
        h.get_by_label_contains("2 files changed").click();
        h.run_steps(2);
        let summary_total = h.get_by_label("\u{2212}2").rect();
        let row_totals: Vec<_> = h
            .get_all_by_label("\u{2212}1")
            .map(|node| node.rect().max.x)
            .collect();
        assert!(!row_totals.is_empty());
        let row_right = row_totals.iter().copied().fold(0.0_f32, f32::max);
        assert!(
            (summary_total.max.x - row_right).abs() < 1.0,
            "summary total right edge {} vs file row right edge {row_right}",
            summary_total.max.x
        );
    }

    #[test]
    fn the_collapsed_row_stays_one_line_inside_400px() {
        use egui_kittest::kittest::Queryable;
        let six: Vec<_> = (1..=6).map(|i| file(&format!("f{i}.rs"), 12, 3)).collect();
        let h = body_harness(six, 400.0);
        let title = h.get_by_label_contains("6 files changed").rect();
        let added = h.get_by_label_contains("+72").rect();
        let removed = h.get_by_label_contains("\u{2212}18").rect();
        for rect in [title, added, removed] {
            assert!(
                rect.min.x >= 0.0 && rect.max.x <= 400.0,
                "inside 400 px: {rect:?}"
            );
        }
        assert!(
            (title.center().y - added.center().y).abs() < 1.0
                && (title.center().y - removed.center().y).abs() < 1.0,
            "one line: title {title:?}, totals {added:?} {removed:?}"
        );
        assert!(
            added.max.x <= 400.0 && removed.max.x <= 400.0,
            "totals stay inside: {added:?} {removed:?}"
        );
    }

    #[test]
    fn paths_color_the_folder_muted_and_keep_the_file_name() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut job = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            job = Some(path_job(
                ui,
                Path::new("very/deeply/nested/folder/ExampleFile.rs"),
                120.0,
            ));
        });
        out.textures_delta.clear();
        let job = job.unwrap();
        assert!(job.text.ends_with("ExampleFile.rs"), "{}", job.text);
        assert!(
            job.text.contains('\u{2026}'),
            "middle truncation: {}",
            job.text
        );
        assert!(job.sections.len() >= 2, "{:?}", job.sections);
        assert_eq!(job.sections[0].format.color, theme::text_muted());
        assert_eq!(job.sections.last().unwrap().format.color, theme::text());
    }

    #[test]
    fn a_stale_review_check_icon_is_warn_colored() {
        assert_eq!(review_check_color(true), theme::warn());
        assert_eq!(review_check_color(false), theme::text());
    }

    #[test]
    fn zero_counts_are_muted_while_nonzero_counts_keep_their_colors() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        assert_eq!(added_color(0), theme::text_muted());
        assert_eq!(removed_color(0), theme::text_muted());
        assert_eq!(added_color(2), theme::ok());
        assert_eq!(removed_color(3), theme::danger());
    }
}
