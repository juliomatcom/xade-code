//! The per-turn "files changed" card and the pure code behind it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{Align, Layout, RichText};
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role};

use crate::settings::theme;
use crate::ui::{controls, icons};
use crate::workspace::diff::model::{is_code_change, DiffData};
use xade_runtime::write_ledger::Owner;

/// One file edited during a turn, summed over its successful calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub added: usize,
    pub removed: usize,
    /// `tool_use_id`s of the edits, in order.
    pub calls: Vec<String>,
    /// Whose change it is: another session may also have changed it, or it was changed
    /// outside any session's tool calls.
    pub owner: Owner,
}

impl From<&crate::chat::turn_files::TurnFile> for FileChange {
    /// No calls: the diff comes from the file's two versions, not from edit tool calls.
    fn from(f: &crate::chat::turn_files::TurnFile) -> Self {
        FileChange {
            path: f.path.clone(),
            added: f.added,
            removed: f.removed,
            calls: Vec::new(),
            owner: f.owner,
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
                owner: Owner::Own,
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

pub(crate) fn added_color(added: usize) -> egui::Color32 {
    if added == 0 {
        theme::text_muted()
    } else {
        theme::ok()
    }
}

pub(crate) fn removed_color(removed: usize) -> egui::Color32 {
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

/// Height of one card row (result card or files-only summary).
pub const CARD_ROW_HEIGHT: f32 = 42.0;
/// The widest a card without a picture grows inside a wider window.
pub(crate) const CARD_MAX_WIDTH: f32 = 760.0;
/// Side padding of a card row and its expanded content.
pub const CARD_ROW_PAD: f32 = 14.0;
/// Gap between the row's right-hand groups.
pub(crate) const CARD_GAP: f32 = 6.0;
/// Gap between added and removed totals.
pub(crate) const CARD_COUNT_GAP: f32 = 4.0;
/// Bottom padding under expanded content.
pub(crate) const CARD_EXPANDED_BOTTOM: f32 = 10.0;
/// Top spacing before expanded content.
pub(crate) const CARD_EXPANDED_TOP: f32 = 2.0;
/// Side of a compact row icon button.
pub(crate) const CARD_ICON: f32 = controls::COMPACT_ICON;

/// Height of expanded file rows (five then Show more, or every row when Show more is on),
/// matching `file_rows`.
pub(crate) fn files_expanded_height(files: usize, show_all: bool) -> f32 {
    if files == 0 {
        return 0.0;
    }
    let rows = if show_all {
        files
    } else {
        files.min(VISIBLE_ROWS)
    } as f32;
    let mut height = rows * 20.0 + (rows - 1.0) * 4.0;
    if !show_all && files > VISIBLE_ROWS {
        height += 4.0 + 20.0;
    }
    height
}

/// Row estimate for a files-only summary card: the 42 px row, plus expanded files.
pub fn row_estimate(files: usize, open: bool, show_all: bool) -> f32 {
    let mut height = CARD_ROW_HEIGHT;
    if open && files > 0 {
        height += CARD_EXPANDED_TOP + CARD_EXPANDED_BOTTOM + files_expanded_height(files, show_all);
    }
    height
}

fn open_id(id: Uuid) -> egui::Id {
    egui::Id::unique(("changes_open", id))
}

/// Whether the card with message id `id` is expanded; a new card starts closed.
pub fn is_expanded(ctx: &egui::Context, id: Uuid) -> bool {
    ctx.data(|d| d.get_temp::<bool>(open_id(id)).unwrap_or(false))
}

pub(crate) fn set_expanded(ctx: &egui::Context, id: Uuid, open: bool) {
    ctx.data_mut(|d| d.insert_temp(open_id(id), open));
}

const DRAWER_ANIM_SECS: f32 = 0.14;

/// Smoothly eased expand factor in `0.0..=1.0` for card `id`.
/// Snaps immediately when `ui.style().animation_time <= 0.0`.
pub(crate) fn expand_progress(ui: &egui::Ui, id: Uuid, open: bool) -> f32 {
    let anim_id = egui::Id::unique(("changes_open_anim", id));
    let duration = if ui.style().animation_time <= 0.0 {
        0.0
    } else {
        DRAWER_ANIM_SECS
    };
    let t = ui.ctx().animate_bool_with_time(anim_id, open, duration);
    // Smoothstep: C1-continuous on open, close, and mid-click reversal.
    t * t * (3.0 - 2.0 * t)
}

fn drawer_height_id(id: Uuid) -> egui::Id {
    egui::Id::unique(("changes_drawer_height", id))
}

/// Draws a card's expanded drawer with a smooth clipped slide-and-fade reveal.
/// Returns `None` while fully closed; draws unclipped at full opacity once settled at `1.0`.
pub(crate) fn show_drawer<R>(
    ui: &mut egui::Ui,
    id: Uuid,
    progress: f32,
    fallback_height: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    if progress <= 0.0 {
        return None;
    }
    let width = ui.available_width();
    let margin = egui::Margin {
        left: CARD_ROW_PAD as i8,
        right: CARD_ROW_PAD as i8,
        top: CARD_EXPANDED_TOP as i8,
        bottom: CARD_EXPANDED_BOTTOM as i8,
    };
    if progress >= 1.0 {
        let resp = egui::Frame::new().inner_margin(margin).show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
        let full_h = resp.response.rect.height();
        ui.ctx()
            .data_mut(|d| d.insert_temp(drawer_height_id(id), full_h));
        return Some(resp.inner);
    }
    let remembered = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(drawer_height_id(id)))
        .unwrap_or(fallback_height)
        .max(1.0);
    let shown_h = (remembered * progress).max(1.0);
    let (slot, _) = ui.allocate_exact_size(egui::vec2(width, shown_h), egui::Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_size(
                slot.min,
                egui::vec2(width, remembered.max(shown_h)),
            ))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.shrink_clip_rect(slot);
    child.multiply_opacity(progress.clamp(0.15, 1.0));
    let resp = egui::Frame::new()
        .inner_margin(margin)
        .show(&mut child, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
    let full_h = resp.response.rect.height();
    ui.ctx()
        .data_mut(|d| d.insert_temp(drawer_height_id(id), full_h));
    Some(resp.inner)
}

fn show_all_id(id: Uuid) -> egui::Id {
    egui::Id::unique(("changes_rows_all", id))
}

/// Whether the card with message id `id` is showing every file row.
pub(crate) fn shows_all(ctx: &egui::Context, id: Uuid) -> bool {
    ctx.data(|d| d.get_temp::<bool>(show_all_id(id)).unwrap_or(false))
}

const REVIEW_ICON_GAP: f32 = 4.0;

fn review_check_color(stale: bool) -> egui::Color32 {
    if stale {
        theme::warn()
    } else {
        theme::text()
    }
}

pub(crate) fn review_icon_width(
    _ui: &egui::Ui,
    state: ReviewState<'_>,
    reviewers: &[(ProviderId, &'static str)],
) -> f32 {
    match state {
        ReviewState::Idle if reviewers.is_empty() => 0.0,
        ReviewState::Idle => CARD_ICON,
        ReviewState::Running { .. } => CARD_ICON,
        ReviewState::Done { .. } => {
            if reviewers.is_empty() {
                CARD_ICON
            } else {
                CARD_ICON + REVIEW_ICON_GAP + CARD_ICON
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
    let button = controls::compact_icon_button(ui, icons::CHANGES_REVIEW);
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

pub(crate) fn review_icons(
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
            let button = controls::compact_icon_button(ui, icons::CHANGES_REVIEW);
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
            let resp = ui.add(controls::compact_icon_button(ui, icons::APPROVE));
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

fn row_text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, theme::text())
        .size()
        .x
}

/// The collapsed summary line: title left, totals and review icons right, and the one arrow that
/// opens the file list.
struct SummaryOut {
    toggled: bool,
    review: Option<ProviderId>,
    scroll_to: Option<Uuid>,
}

fn file_summary_row(
    ui: &mut egui::Ui,
    id: Uuid,
    files: &[FileChange],
    source: Source,
    open: bool,
    state: ReviewState<'_>,
    reviewers: &[(ProviderId, &'static str)],
) -> SummaryOut {
    let t = &crate::i18n::t().chat;
    let title = source_title(files.len(), source);
    let (added, removed) = files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
    let width = ui.available_width();
    let (row_rect, row_resp) =
        ui.allocate_exact_size(egui::vec2(width, CARD_ROW_HEIGHT), egui::Sense::hover());
    let inner = egui::Rect::from_min_max(
        egui::pos2(row_rect.left() + CARD_ROW_PAD, row_rect.top()),
        egui::pos2(row_rect.right() - CARD_ROW_PAD, row_rect.bottom()),
    );
    let arrow_left = inner.right() - CARD_ICON;
    let arrow_rect = egui::Rect::from_min_size(
        egui::pos2(arrow_left, row_rect.center().y - CARD_ICON / 2.0),
        egui::vec2(CARD_ICON, CARD_ICON),
    );
    let review_width = review_icon_width(ui, state, reviewers);
    let review_right = arrow_left - CARD_GAP;
    let review_left = review_right - review_width;
    let added_text = format!("+{added}");
    let removed_text = format!("\u{2212}{removed}");
    let counts_width =
        row_text_width(ui, &added_text) + CARD_COUNT_GAP + row_text_width(ui, &removed_text);
    let totals_right = if review_width > 0.0 {
        review_left - CARD_GAP
    } else {
        arrow_left - CARD_GAP
    };
    let totals_left = (totals_right - counts_width).max(inner.left());
    let title_right = (totals_left - CARD_GAP).max(inner.left());

    let title_rect = egui::Rect::from_min_max(inner.min, egui::pos2(title_right, inner.bottom()));
    let mut title_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(title_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    title_ui.shrink_clip_rect(title_rect);
    title_ui.add(
        egui::Label::new(RichText::new(title).strong())
            .truncate()
            .selectable(false),
    );

    let counts_rect = egui::Rect::from_min_max(
        egui::pos2(totals_left, inner.top()),
        egui::pos2(totals_right, inner.bottom()),
    );
    let mut totals_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(counts_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    totals_ui.style_mut().interaction.selectable_labels = false;
    totals_ui.spacing_mut().item_spacing.x = CARD_COUNT_GAP;
    counts(&mut totals_ui, added, removed);

    let mut review = None;
    let mut scroll_to = None;
    let review_rect = if review_width > 0.0 {
        let rect = egui::Rect::from_min_max(
            egui::pos2(review_left.max(inner.left()), inner.top()),
            egui::pos2(review_right.max(inner.left()), inner.bottom()),
        );
        let mut review_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        review_ui.spacing_mut().item_spacing.x = REVIEW_ICON_GAP;
        let control = review_icons(&mut review_ui, state, reviewers);
        review = control.review;
        scroll_to = control.scroll_to;
        Some(rect)
    } else {
        None
    };

    let (glyph, label) = if open {
        (icons::EXPANDED, t.result_hide_files)
    } else {
        (icons::COLLAPSED, t.result_show_files)
    };
    let arrow_clicked = controls::card_icon_button(
        ui,
        arrow_rect,
        egui::Id::unique(("files_arrow", id)),
        glyph,
        label,
        theme::text_muted(),
    );
    let (pointer, primary_clicked) = ui.input(|i| {
        (
            i.pointer.interact_pos().or(i.pointer.hover_pos()),
            i.pointer.primary_clicked(),
        )
    });
    let over_other = pointer.is_some_and(|pos| {
        review_rect.is_some_and(|r| r.contains(pos)) || arrow_rect.contains(pos)
    });
    if row_resp.contains_pointer() && !over_other {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let row_clicked = row_resp.contains_pointer() && primary_clicked && !over_other;
    let toggled = arrow_clicked || row_clicked;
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
    let candidate = |keep: usize| {
        let front = keep / 2;
        let back = keep - front;
        let mut candidate = String::new();
        candidate.extend(&chars[..front]);
        candidate.push_str(ellipsis);
        candidate.extend(&chars[chars.len() - back..]);
        candidate
    };
    let mut fits = 0;
    let mut over = chars.len();
    while over - fits > 1 {
        let keep = (fits + over) / 2;
        if measure(&candidate(keep)) <= max_width {
            fits = keep;
        } else {
            over = keep;
        }
    }
    if fits == 0 {
        return ellipsis.to_string();
    }
    candidate(fits)
}

/// Cached path `LayoutJob`s for the last drawn frame, like `egui::cache::FrameCache`: lookup and
/// insert are separate so measuring text stays outside the memory lock.
#[derive(Default)]
struct PathJobCache {
    generation: u32,
    jobs: HashMap<u64, (u32, egui::text::LayoutJob)>,
}

impl PathJobCache {
    fn get(&mut self, key: u64) -> Option<egui::text::LayoutJob> {
        let (generation, job) = self.jobs.get_mut(&key)?;
        *generation = self.generation;
        Some(job.clone())
    }

    fn insert(&mut self, key: u64, job: egui::text::LayoutJob) {
        self.jobs.insert(key, (self.generation, job));
    }
}

impl egui::cache::CacheTrait for PathJobCache {
    fn update(&mut self) {
        let current = self.generation;
        self.jobs
            .retain(|_, (generation, _)| *generation == current);
        self.generation = self.generation.wrapping_add(1);
    }

    fn len(&self) -> usize {
        self.jobs.len()
    }
}

fn path_job(ui: &egui::Ui, rel: &Path, max_width: f32) -> egui::text::LayoutJob {
    path_job_with_colors(ui, rel, max_width, theme::text(), theme::text_muted())
}

fn path_job_with_colors(
    ui: &egui::Ui,
    rel: &Path,
    max_width: f32,
    text_color: egui::Color32,
    muted_color: egui::Color32,
) -> egui::text::LayoutJob {
    let max_width = max_width.floor();
    let text = rel.to_string_lossy();
    let font = egui::TextStyle::Button.resolve(ui.style());
    let width_key = max_width.round() as i32;
    let key = egui::util::hash((
        text.as_ref(),
        width_key,
        &font,
        ui.ctx().pixels_per_point().to_bits(),
        text_color,
        muted_color,
    ));
    if let Some(job) = ui.memory_mut(|m| m.caches.cache::<PathJobCache>().get(key)) {
        return job;
    }
    let job = layout_path_job(ui, &text, max_width, &font, text_color, muted_color);
    ui.memory_mut(|m| m.caches.cache::<PathJobCache>().insert(key, job.clone()));
    job
}

fn layout_path_job(
    ui: &egui::Ui,
    text: &str,
    max_width: f32,
    font: &egui::FontId,
    text_color: egui::Color32,
    muted_color: egui::Color32,
) -> egui::text::LayoutJob {
    let (folder, name) = match text.rsplit_once('/') {
        Some((folder, name)) => (folder, name),
        None => ("", text),
    };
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
            format(text_color),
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
            job.append(&folder_text, 0.0, format(muted_color));
        }
    }
    if !added_name {
        job.append(name, 0.0, format(text_color));
    }
    job.wrap.max_width = f32::INFINITY;
    job
}

fn file_row(ui: &mut egui::Ui, index: usize, cwd: &Path, file: &FileChange) -> Option<usize> {
    let t = &crate::i18n::t().chat;
    let rel = file.path.strip_prefix(cwd).unwrap_or(&file.path);
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            counts(ui, file.added, file.removed);
            match file.owner {
                Owner::Shared => {
                    ui.weak(t.changes_shared)
                        .on_hover_text(t.changes_shared_tip);
                }
                Owner::Unknown => {
                    ui.weak(t.changes_unknown)
                        .on_hover_text(t.changes_unknown_tip);
                }
                Owner::Own | Owner::Other => {}
            }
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

pub(crate) fn file_rows(
    ui: &mut egui::Ui,
    id: Uuid,
    cwd: &Path,
    files: &[FileChange],
) -> Option<usize> {
    let t = &crate::i18n::t().chat;
    let show_all_id = show_all_id(id);
    let mut show_all = shows_all(ui.ctx(), id);
    let shown = if show_all {
        files.len()
    } else {
        files.len().min(VISIBLE_ROWS)
    };
    let mut clicked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        for (i, f) in files.iter().take(shown).enumerate() {
            if let Some(index) = file_row(ui, i, cwd, f) {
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
    let out = file_summary_row(ui, id, files, source, open, review, reviewers);
    if out.toggled {
        open = !open;
        set_expanded(ui.ctx(), id, open);
    }
    let progress = expand_progress(ui, id, open);
    let show_all = shows_all(ui.ctx(), id);
    let fallback_h =
        CARD_EXPANDED_TOP + CARD_EXPANDED_BOTTOM + files_expanded_height(files.len(), show_all);
    let file = if !files.is_empty() {
        show_drawer(ui, id, progress, fallback_h, |ui| {
            file_rows(ui, id, cwd, files)
        })
        .flatten()
    } else {
        None
    };
    CardOut {
        file,
        review: out.review,
        scroll_to: out.scroll_to,
    }
}

/// Draws the result card shape: one rounded surface with the given fill and a 1 px outline,
/// clearing item spacing so a picture and the row below touch.
pub(crate) fn card_frame<R>(
    ui: &mut egui::Ui,
    width: f32,
    fill: egui::Color32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let response = egui::Frame::new()
        .fill(fill)
        .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(width);
            add(ui)
        });
    ui.painter().rect_stroke(
        response.response.rect,
        egui::CornerRadius::same(theme::CARD_RADIUS),
        egui::Stroke::new(1.0, theme::border_card()),
        egui::StrokeKind::Inside,
    );
    response.inner
}

/// Draws the framed, collapsible files card used for older/docs-only turns, with its review icon
/// at the right end of the row.
pub fn show_with_review(
    ui: &mut egui::Ui,
    id: Uuid,
    cwd: &Path,
    files: &[FileChange],
    source: Source,
    reviewers: &[(ProviderId, &'static str)],
) -> CardOut {
    let width = ui.available_width().min(CARD_MAX_WIDTH);
    card_frame(ui, width, theme::card_fill(), |ui| {
        body_with_review(ui, id, cwd, files, source, ReviewState::Idle, reviewers)
    })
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
            starts_turn: false,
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
    fn row_estimate_matches_the_new_row_and_files_drawer() {
        assert_eq!(row_estimate(0, false, false), CARD_ROW_HEIGHT);
        assert_eq!(row_estimate(6, false, false), CARD_ROW_HEIGHT);
        assert_eq!(
            row_estimate(6, true, false),
            CARD_ROW_HEIGHT
                + CARD_EXPANDED_TOP
                + CARD_EXPANDED_BOTTOM
                + files_expanded_height(6, false)
        );
        assert!(row_estimate(6, true, false) > row_estimate(1, true, false));
        assert_eq!(files_expanded_height(12, true), 12.0 * 20.0 + 11.0 * 4.0);
        assert_eq!(
            row_estimate(12, true, true),
            CARD_ROW_HEIGHT + CARD_EXPANDED_TOP + CARD_EXPANDED_BOTTOM + 12.0 * 20.0 + 11.0 * 4.0
        );
        assert!(row_estimate(12, true, true) > row_estimate(12, true, false));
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
            owner: Owner::Own,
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
    fn the_framed_card_caps_its_width_and_still_fits_a_narrow_window() {
        let files = [FileChange {
            path: PathBuf::from("/w/a.rs"),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            owner: Owner::Own,
        }];
        let card_width = |width: f32| -> f32 {
            let ctx = egui::Context::default();
            crate::settings::theme::apply(&ctx);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 600.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show_with_review(ui, Uuid::nil(), Path::new("/w"), &files, Source::Edits, &[]);
            });
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.width())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        assert!((card_width(1400.0) - CARD_MAX_WIDTH).abs() < 0.5);
        let narrow = card_width(400.0);
        assert!(narrow > 0.0 && narrow <= 400.0, "narrow width {narrow}");
    }

    #[test]
    fn a_card_scrolled_out_of_its_view_paints_no_text_outside_it() {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let files = vec![FileChange {
            path: PathBuf::from("/w/a.rs"),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            owner: Owner::Own,
        }];
        // The view starts below the card, as when the chat scrolls it under the header.
        let view = egui::Rect::from_min_max(egui::pos2(0.0, 300.0), egui::pos2(600.0, 600.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_clip_rect(view);
            show_with_review(ui, Uuid::nil(), Path::new("/w"), &files, Source::Tree, &[]);
        });
        out.textures_delta.clear();
        let spilled: Vec<_> = out
            .shapes
            .iter()
            .filter(|c| matches!(c.shape, egui::Shape::Text(_)) && !view.contains_rect(c.clip_rect))
            .map(|c| c.clip_rect)
            .filter(|r| r.is_positive())
            .collect();
        assert!(spilled.is_empty(), "{spilled:?}");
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
            owner: Owner::Own,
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
        let t = &crate::i18n::EN.chat;
        h.get_by_label(t.result_show_files).click();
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

        h.get_by_label(t.result_hide_files).click();
        h.run_steps(2);
        for i in 1..=6 {
            assert!(h.query_by_label_contains(&format!("f{i}.rs")).is_none());
        }
        h.get_by_label(t.result_show_files).click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("f1.rs").is_some());
    }

    #[test]
    fn one_file_also_starts_collapsed_and_expands_on_click() {
        use egui_kittest::kittest::Queryable;
        let mut h = body_harness(vec![file("a.rs", 2, 1)], 500.0);
        assert!(h.query_by_label_contains("1 file changed").is_some());
        assert!(h.query_by_label_contains("a.rs").is_none());
        h.get_by_label(crate::i18n::EN.chat.result_show_files)
            .click();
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
    fn the_file_row_totals_align_to_the_expanded_right_edge() {
        use egui_kittest::kittest::Queryable;
        let mut h = body_harness(vec![file("a.rs", 2, 1), file("b.rs", 2, 1)], 500.0);
        h.get_by_label(crate::i18n::EN.chat.result_show_files)
            .click();
        h.run_steps(2);
        let row_totals: Vec<_> = h
            .get_all_by_label("\u{2212}1")
            .map(|node| node.rect().max.x)
            .collect();
        assert!(!row_totals.is_empty());
        let row_right = row_totals.iter().copied().fold(0.0_f32, f32::max);
        let arrow_right = h
            .get_by_label(crate::i18n::EN.chat.result_hide_files)
            .rect()
            .max
            .x;
        assert!(
            (arrow_right - row_right).abs() < 1.0,
            "expanded right edge {arrow_right} vs file row right edge {row_right}"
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
    fn path_job_cache_reuses_only_the_same_path_width_and_colors() {
        use egui::cache::CacheTrait as _;

        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let rel = Path::new("very/deeply/nested/folder/ExampleFile.rs");
        let text_color = theme::text();
        let muted_color = theme::text_muted();
        let other_text = egui::Color32::from_rgb(0x11, 0x22, 0x33);
        let other_muted = egui::Color32::from_rgb(0x44, 0x55, 0x66);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let first = path_job_with_colors(ui, rel, 120.4, text_color, muted_color);
            let same = path_job_with_colors(ui, rel, 120.0, text_color, muted_color);
            assert_eq!(first, same, "same path and rounded-down width reuse it");
            let len = ui
                .ctx()
                .memory_mut(|m| m.caches.cache::<PathJobCache>().len());
            assert_eq!(len, 1, "same key reuses one cache entry");
            let wider = path_job_with_colors(ui, rel, 140.0, text_color, muted_color);
            let len = ui
                .ctx()
                .memory_mut(|m| m.caches.cache::<PathJobCache>().len());
            assert_eq!(len, 2, "a different width is a separate entry");
            assert_ne!(first, wider);
            let recolored = path_job_with_colors(ui, rel, 120.0, other_text, other_muted);
            let len = ui
                .ctx()
                .memory_mut(|m| m.caches.cache::<PathJobCache>().len());
            assert_eq!(len, 3, "a different theme color is a separate entry");
            assert_ne!(first, recolored);
            assert_eq!(
                recolored.sections[0].format.color, other_muted,
                "folder keeps the muted color passed in"
            );
            assert_eq!(recolored.sections.last().unwrap().format.color, other_text);
        });
        out.textures_delta.clear();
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
    #[test]
    fn clicking_anywhere_on_the_summary_row_toggles_open() {
        use egui_kittest::kittest::Queryable;
        let mut h = body_harness(vec![file("a.rs", 2, 1)], 500.0);
        assert!(h.query_by_label_contains("a.rs").is_none());
        h.get_by_label_contains("1 file changed").click();
        h.run_steps(2);
        assert!(
            h.query_by_label_contains("a.rs").is_some(),
            "clicking the row title opens the card"
        );
        h.get_all_by_label("+2").next().unwrap().click();
        h.run_steps(2);
        assert!(
            h.query_by_label_contains("a.rs").is_none(),
            "clicking the totals closes the card"
        );
    }

    #[test]
    fn a_file_change_keeps_its_owner() {
        use crate::chat::turn_files::TurnFile;

        let file = |owner| TurnFile {
            owner,
            ..Default::default()
        };
        assert_eq!(FileChange::from(&file(Owner::Own)).owner, Owner::Own);
        assert_eq!(FileChange::from(&file(Owner::Shared)).owner, Owner::Shared);
        assert_eq!(
            FileChange::from(&file(Owner::Unknown)).owner,
            Owner::Unknown
        );
        assert_eq!(FileChange::from(&file(Owner::Other)).owner, Owner::Other);
    }

    #[test]
    fn shared_and_unknown_file_tags_show_but_own_does_not() {
        use egui_kittest::kittest::Queryable;
        let mut files = vec![
            file("own.rs", 1, 0),
            file("shared.rs", 1, 0),
            file("unknown.rs", 1, 0),
        ];
        files[1].owner = Owner::Shared;
        files[2].owner = Owner::Unknown;
        let mut h = body_harness(files, 600.0);
        h.get_by_label(crate::i18n::EN.chat.result_show_files)
            .click();
        h.run_steps(2);
        assert_eq!(h.query_all_by_label("shared").count(), 1);
        assert_eq!(h.query_all_by_label("unknown").count(), 1);
    }

    #[test]
    fn middle_truncate_finds_the_longest_fit_by_binary_search() {
        use std::cell::Cell;

        let text: String = (0..200)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let calls = Cell::new(0);
        let measure = |s: &str| {
            calls.set(calls.get() + 1);
            s.chars().count() as f32
        };
        let out = middle_truncate(&text, 12.0, &measure);
        let chars: Vec<char> = text.chars().collect();
        let mut expected: String = chars[..5].iter().collect();
        expected.push('\u{2026}');
        expected.extend(&chars[194..]);
        assert_eq!(out, expected);
        assert!(out.chars().count() <= 12);
        assert!(calls.get() <= 12, "{} measure calls", calls.get());
    }

    #[test]
    fn drawer_expand_animates_smoothly_when_enabled_and_snaps_when_disabled() {
        let ctx = egui::Context::default();
        let id = Uuid::new_v4();
        let run = |time: f64, anim_time: f32, open: bool| -> f32 {
            let mut progress = 0.0;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600.0, 400.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    ui.style_mut().animation_time = anim_time;
                    progress = expand_progress(ui, id, open);
                },
            );
            out.textures_delta.clear();
            progress
        };

        // Start closed with animations enabled.
        assert_eq!(run(0.0, DRAWER_ANIM_SECS, false), 0.0);
        // Trigger expand at t = 0.0, then sample halfway through (70 ms).
        let _ = run(0.0, DRAWER_ANIM_SECS, true);
        let mid = run(0.07, DRAWER_ANIM_SECS, true);
        assert!(
            mid > 0.0 && mid < 1.0,
            "mid-expand progress should be strictly between 0 and 1, got {mid}"
        );
        // Settled after full duration.
        assert_eq!(run(0.20, DRAWER_ANIM_SECS, true), 1.0);
        // Mid-collapse at +70 ms.
        let _ = run(0.20, DRAWER_ANIM_SECS, false);
        let mid_close = run(0.27, DRAWER_ANIM_SECS, false);
        assert!(
            mid_close > 0.0 && mid_close < 1.0,
            "mid-collapse progress should be strictly between 0 and 1, got {mid_close}"
        );
        assert_eq!(run(0.45, DRAWER_ANIM_SECS, false), 0.0);

        // With animation_time == 0.0, toggles snap immediately.
        assert_eq!(run(0.50, 0.0, true), 1.0);
        assert_eq!(run(0.51, 0.0, false), 0.0);
    }
}
