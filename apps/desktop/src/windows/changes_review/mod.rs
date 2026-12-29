//! The Changes Review view: the source picker, the stats row, the treemap of the review's files and the
//! panel of the selected one. The host owns the run: `show` returns what the user asked for and the
//! host answers with `start` / `finish` / `finish_diff`.

mod ai_ui;
mod comment;
mod panel;
mod state;
mod stats;
mod summary;
mod treemap_view;

use egui::{vec2, Align, Key, Layout, Rect, RichText, Sense, Ui, UiBuilder};
use egui_commonmark::CommonMarkCache;
use xade_core::ProviderId;

pub use state::{AiChoice, Approval, ChangesReviewState, Reviewer, SourceMode};

use crate::i18n;
use crate::settings::theme;
use crate::ui::icons;
use crate::ui::splitter::{self, Axis, Drag};
use crate::workspace::changes_review::source::LineComment;
use crate::workspace::changes_review::{CompareSpec, ReviewError};

const STRIP_H: f32 = 40.0;
/// Smallest width of the treemap and of the file panel.
const MIN_TREE_W: f32 = 260.0;
const MIN_PANEL_W: f32 = 320.0;
/// Default share of the width for the file panel.
const PANEL_SHARE: f32 = 0.4;

/// An AI review the user can ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiJob {
    /// A risk, a reason and test coverage for every file, and a summary of the change.
    Triage,
    /// The full review of one file (repo-relative path), with findings.
    File(String),
}

/// What the app tells the view besides the review itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Opts<'a> {
    /// The providers an AI review can be asked of; no AI controls when empty.
    pub ai_providers: &'a [(ProviderId, &'static str)],
    /// The title of the chat an `Ask in chat` goes to; no button when `None`.
    pub chat_target: Option<&'a str>,
}

/// What the host should do after a frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewAction {
    /// Run this review: call `start`, then `finish` with its result.
    Analyze(CompareSpec),
    RefreshBranches {
        fetch: bool,
    },
    /// Load this file's diff (repo-relative path): answer with `finish_diff`.
    LoadDiff(String),
    /// Open this file of the repo in the editor, at `line` when known.
    OpenEditor {
        path: String,
        line: Option<usize>,
    },
    /// Ask which model `provider` runs `job` on, then run it.
    PickAi {
        job: AiJob,
        provider: ProviderId,
    },
    /// Run `job` on the model the window used last.
    RunAi(AiJob),
    /// Stop every AI call.
    CancelAi,
    /// Put this in the message box of the review's chat, without sending it.
    AskInChat(String),
    /// Send the user's approval to the PR at this link, once they confirmed it.
    ApprovePr(String),
    /// Post this comment on a line of the PR, once the user wrote it in the popup and pressed Post.
    PostComment(LineComment),
}

/// The words of a run's error.
pub fn error_text(e: &ReviewError) -> String {
    let t = &i18n::t().windows;
    match e {
        ReviewError::GitMissing => t.pr_err_git_missing.into(),
        ReviewError::NotARepo => t.pr_err_not_repo.into(),
        ReviewError::GhMissing => t.pr_err_gh_missing.into(),
        ReviewError::GhUnauthenticated => t.pr_err_gh_auth.into(),
        ReviewError::PrNotLocal => t.pr_err_pr_not_local.into(),
        ReviewError::Failed(why) => (t.pr_err_failed)(why),
    }
}

/// The words of an approval's error: what `gh` said, not "analysis failed".
pub fn approval_error_text(e: &ReviewError) -> String {
    match e {
        ReviewError::Failed(why) => why.clone(),
        other => error_text(other),
    }
}

/// One frame of the view. `focused` is whether this window has the keyboard. The host handles
/// the returned action.
pub fn show(
    ui: &mut Ui,
    state: &mut ChangesReviewState,
    focused: bool,
    opts: &Opts,
    md: &mut CommonMarkCache,
) -> Option<ViewAction> {
    let strip = source_strip(ui, state, opts);
    let body = body(ui, state, focused, opts, md, strip.is_none());
    let popup = comment::popup(ui.ctx(), ui.make_persistent_id("pr_comment"), state);
    strip.or(body).or(popup)
}

fn source_strip(ui: &mut Ui, state: &mut ChangesReviewState, opts: &Opts) -> Option<ViewAction> {
    let t = &i18n::t().windows;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), STRIP_H), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::bg_file());
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0, theme::border()),
    );
    let mut action = None;
    let inner = UiBuilder::new()
        .max_rect(rect.shrink2(vec2(8.0, 3.0)))
        .layout(Layout::left_to_right(Align::Center));
    ui.scope_builder(inner, |ui| {
        let modes = [
            (SourceMode::WorkingTree, t.pr_source_tree),
            (SourceMode::Refs, t.pr_source_refs),
            (SourceMode::GitHubPr, t.pr_source_pr),
        ];
        let current = modes
            .iter()
            .find(|(m, _)| *m == state.mode)
            .map_or("", |(_, l)| *l);
        let before = state.mode;
        let mut enter = false;
        egui::ComboBox::from_id_salt("pr_source")
            .selected_text(current)
            .width(130.0)
            .show_ui(ui, |ui| {
                for (mode, label) in modes {
                    ui.selectable_value(&mut state.mode, mode, label);
                }
            });
        if state.mode != before && state.mode == SourceMode::Refs && state.branches.is_empty() {
            action = Some(ViewAction::RefreshBranches { fetch: false });
        }
        match state.mode {
            SourceMode::Refs => {
                branch_picker(
                    ui,
                    "pr_base",
                    t.pr_base,
                    &state.branches,
                    &mut state.base_ref,
                );
                ui.label(RichText::new("\u{2190}").small().color(theme::text_muted()));
                branch_picker(
                    ui,
                    "pr_head",
                    t.pr_head,
                    &state.branches,
                    &mut state.head_ref,
                );
                if ui
                    .add(egui::Button::new(crate::ui::icons::RETRY))
                    .on_hover_text(t.pr_refresh_branches)
                    .clicked()
                {
                    action = Some(ViewAction::RefreshBranches { fetch: true });
                }
            }
            SourceMode::GitHubPr => {
                let input = ui
                    .add(
                        egui::TextEdit::singleline(&mut state.pr_input)
                            .hint_text(t.pr_input_hint)
                            .desired_width(226.0),
                    )
                    .on_hover_text(t.pr_input_note);
                // Enter in the field is Analyze.
                enter = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            }
            SourceMode::WorkingTree => {}
        }
        let spec = state.spec();
        let ready = spec.is_some() && !state.loading;
        if ui
            .add_enabled(ready, egui::Button::new(t.pr_analyze))
            .clicked()
            || (enter && ready)
        {
            if let Some(spec) = spec {
                action = Some(ViewAction::Analyze(spec));
            }
        }
        // The AI buttons take the right end of the strip.
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // Approve is the rightmost, Review all with AI beside it.
            if let Some(approve) = approve_controls(ui, state) {
                action = Some(approve);
            }
            if let Some(ai) = ai_ui::controls(ui, state, opts) {
                action = Some(ai);
            }
        });
    });
    action
}

/// The approval of the PR on screen, in a right-to-left row: Approve, which asks to confirm, then
/// the confirmed send, and how it ended. Nothing for a merged or closed PR or a source that is not
/// one. A narrow row drops it.
fn approve_controls(ui: &mut Ui, state: &mut ChangesReviewState) -> Option<ViewAction> {
    const ROOM: f32 = 260.0;
    let t = &i18n::t().windows;
    let review_is_pr = state.review.as_ref().is_some_and(|r| r.pr_state.is_some());
    if !review_is_pr || ui.available_width() < ROOM {
        return None;
    }
    if state.approval == Approval::Done {
        ui.label(RichText::new(icons::with(icons::APPROVE, t.pr_approved)).color(theme::ok()));
        return None;
    }
    state.approvable()?;
    match state.approval.clone() {
        Approval::Idle | Approval::Failed(_) => {
            if let Approval::Failed(why) = &state.approval {
                let said = (t.pr_approve_failed)(why);
                // The strip is narrow: the line is cut to fit and the whole of it is on hover.
                ui.add(
                    egui::Label::new(RichText::new(&said).small().color(theme::danger()))
                        .truncate(),
                )
                .on_hover_text(said);
            }
            let button = ui
                .add(egui::Button::new(icons::with(icons::APPROVE, t.pr_approve)))
                .on_hover_text(t.pr_approve_tip);
            if button.clicked() {
                state.approval = Approval::Confirm;
            }
            None
        }
        Approval::Confirm => {
            let mut sent = None;
            if ui.add(egui::Button::new(t.pr_approve_cancel)).clicked() {
                state.approval = Approval::Idle;
            }
            let confirm = ui
                .add(egui::Button::new(icons::with(
                    icons::APPROVE,
                    t.pr_approve_confirm,
                )))
                .on_hover_text(t.pr_approve_tip);
            if confirm.clicked() {
                sent = state.confirm_approval().map(ViewAction::ApprovePr);
            }
            sent
        }
        Approval::Running => {
            ui.label(
                RichText::new(t.pr_approving)
                    .small()
                    .color(theme::text_muted()),
            );
            crate::ui::spinner(ui, 12.0);
            None
        }
        Approval::Done => None,
    }
}

fn branch_picker(ui: &mut Ui, id: &str, label: &str, branches: &[String], value: &mut String) {
    let t = &i18n::t().windows;
    crate::ui::search_select::SearchSelect {
        id: ui.make_persistent_id(id),
        placeholder: t.pr_pick_ref,
        search_hint: t.pr_search_ref,
        empty_text: t.pr_no_ref_match,
        hover_text: Some(label),
        width: 140.0,
        max_width: Some(200.0),
        popup_width: 340.0,
        allow_custom: true,
        monospace: true,
        icon: None,
    }
    .show(ui, branches, value);
}

/// What the run left: a note (spinner, error, hint, nothing changed) or the review. `can_ask` is
/// whether the frame has not yet asked the host for something else.
fn body(
    ui: &mut Ui,
    state: &mut ChangesReviewState,
    focused: bool,
    opts: &Opts,
    md: &mut CommonMarkCache,
    can_ask: bool,
) -> Option<ViewAction> {
    let t = &i18n::t().windows;
    if state.loading {
        return note(ui, t.pr_loading, theme::text_muted(), true);
    }
    if let Some(e) = &state.error {
        return note(ui, &error_text(e), theme::danger(), false);
    }
    match &state.review {
        None => return note(ui, t.pr_idle, theme::text_muted(), false),
        Some(r) if r.files.is_empty() => return note(ui, t.pr_empty, theme::text_muted(), false),
        Some(_) => {}
    }
    stats::show(ui, state);
    let banner = summary::show(ui, state, opts, md);
    let (body, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let total = body.width();
    // The file panel is there while a file is selected; closing it gives the map the whole width.
    let panel_open = state.selected.is_some();
    let panel_w = if panel_open {
        splitter::fit(
            state.split_x,
            total * PANEL_SHARE,
            total,
            MIN_PANEL_W,
            MIN_TREE_W,
        )
    } else {
        0.0
    };
    let x = body.right() - panel_w;
    let tree = Rect::from_min_max(body.min, egui::pos2(x, body.bottom()));
    let panel = Rect::from_min_max(egui::pos2(x + 1.0, body.top()), body.max);

    keys(ui, state, focused, tree);
    if let Some(path) = treemap_view::show(ui, tree, state) {
        state.selected = Some(path);
    }
    let shown = if panel_open {
        panel::show(ui, panel, state, opts)
    } else {
        None
    };
    // The diff of what is selected is asked for once, when nothing else was asked this frame (it
    // would be lost); the panel shows a spinner until it lands.
    let asked = banner.or(shown);
    let load = if can_ask && asked.is_none() {
        state
            .selected
            .clone()
            .filter(|p| state.want_diff(p))
            .map(ViewAction::LoadDiff)
    } else {
        None
    };

    summary::divider(ui, state);
    if panel_open {
        let line = Rect::from_min_max(egui::pos2(x, body.top()), egui::pos2(x, body.bottom()));
        match splitter::divider(ui, ui.scope_id().with("pr_split_x"), line, Axis::Vertical) {
            Drag::To(px) => {
                state.split_x = Some(splitter::fit(
                    Some(body.right() - px),
                    0.0,
                    total,
                    MIN_PANEL_W,
                    MIN_TREE_W,
                ));
            }
            Drag::Reset => state.split_x = None,
            Drag::None => {}
        }
    }
    asked.or(load)
}

/// A message centered in the space left, with a spinner while `waiting`.
fn note(ui: &mut Ui, text: &str, color: egui::Color32, waiting: bool) -> Option<ViewAction> {
    let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    if waiting {
        let row = Rect::from_center_size(area.center(), vec2(180.0, 20.0));
        let mut inner = ui.new_child(
            UiBuilder::new()
                .max_rect(row)
                .layout(Layout::left_to_right(Align::Center)),
        );
        crate::ui::spinner(&mut inner, 12.0);
        inner.label(RichText::new(text).color(color));
    } else {
        centered_label(ui, area, text, color);
    }
    None
}

/// `text` in the middle of `area`, wrapped to its width.
pub(super) fn centered_label(ui: &mut Ui, area: Rect, text: &str, color: egui::Color32) {
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(area.shrink2(vec2(20.0, 0.0)))
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
    );
    inner.label(RichText::new(text).color(color));
}

/// J / K step through the files riskiest first, M marks the selected one reviewed, and the arrow
/// keys step too while the treemap is under the pointer. Only for the focused window, and never
/// while a text field has the keyboard.
fn keys(ui: &mut Ui, state: &mut ChangesReviewState, focused: bool, tree: Rect) {
    let ctx = ui.ctx().clone();
    if !focused || ctx.text_edit_focused() {
        return;
    }
    let over_tree = ctx
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|p| tree.contains(p));
    let none = egui::Modifiers::NONE;
    let (next, prev, mark) = ctx.input_mut(|i| {
        let mut next = i.consume_key(none, Key::J);
        let mut prev = i.consume_key(none, Key::K);
        if over_tree {
            next |= i.consume_key(none, Key::ArrowDown);
            prev |= i.consume_key(none, Key::ArrowUp);
        }
        (next, prev, i.consume_key(none, Key::M))
    });
    if next {
        state.select_step(1);
    }
    if prev {
        state.select_step(-1);
    }
    if mark {
        if let Some(path) = state.selected.clone() {
            state.toggle_reviewed(&path);
        }
    }
}
