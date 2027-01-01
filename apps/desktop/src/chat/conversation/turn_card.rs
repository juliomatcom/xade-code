//! The card a finished turn ends with, shared by a chat and the Team feed.

use std::collections::HashMap;
use std::path::Path;

use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role, TurnCheckRun, TurnModel};
use xade_proof::{call_command, check_command, LastEdit};

use super::{is_diff_review, row};
use crate::app::SessionVm;
use crate::chat::changes_summary::{self, ChangesCache, FileChange, ReviewState, Source};
use crate::chat::media::{MediaCache, MediaKey};
use crate::chat::result_card::{self, CardMode, CardView, ResultCardAction, ResultCardCache};
use crate::chat::shader::ShaderOwner;
use crate::chat::turn_files::TurnChanges;
use crate::settings::theme;
use crate::ui::scroll_list::{self, RowSpec, Rows};
use crate::ui::{controls, icons};
use crate::workspace::changes_review::risk::is_docs_path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TurnCardKind {
    /// The result card: code changed or checks ran. Only a session's latest such turn.
    Full,
    PictureOnly,
    /// The checks and files of any other turn that reported checks.
    Row,
    /// Just the changed files.
    Framed,
}

/// The finished turns of `messages`, as `(start, end)` message indices.
pub(crate) fn finished_turns(messages: &[Message], busy: bool) -> Vec<(usize, usize)> {
    let mut turns = Vec::new();
    let mut start = 0;
    for (i, m) in messages.iter().enumerate() {
        if starts_card_turn(m) {
            start = i;
        }
        if turn_ends(messages, i, busy) {
            turns.push((start, i));
        }
    }
    turns
}

/// The model of a finished turn ending at `end_at`, matched before the next finished turn
/// `next_end_at`; skipped when the model id is empty.
pub(crate) fn turn_model_for(
    turn_models: &[TurnModel],
    end_at: OffsetDateTime,
    next_end_at: Option<OffsetDateTime>,
) -> Option<&TurnModel> {
    let model = turn_models.iter().find(|tm| {
        tm.created_at >= end_at && next_end_at.is_none_or(|next| tm.created_at < next)
    })?;
    (!model.model_id.trim().is_empty()).then_some(model)
}

/// The models of the finished turns still present after a rewind, in order.
pub(crate) fn retained_turn_models(
    messages: &[Message],
    kept: &std::collections::HashSet<Uuid>,
    turn_models: &[TurnModel],
) -> Vec<TurnModel> {
    let finished = finished_turns(messages, false);
    let mut retained: Vec<TurnModel> = Vec::new();
    for (k, &(start, end)) in finished.iter().enumerate() {
        if !messages[start..=end]
            .iter()
            .all(|message| kept.contains(&message.id))
        {
            continue;
        }
        let end_at = messages[end].created_at;
        let next_end_at = finished
            .get(k + 1)
            .map(|&(_, next)| messages[next].created_at);
        if let Some(model) = turn_model_for(turn_models, end_at, next_end_at) {
            if !retained.contains(model) {
                retained.push(model.clone());
            }
        }
    }
    retained
}

/// The card one finished turn gets: `has_files` and `code_changed` come from its files (saved
/// turn log or edit tool calls), `data` from its checks and visuals, and `picture_ready` says
/// whether a picture it showed can be drawn (present when the caller has no media cache).
/// Shared by the desktop transcript and the phone relay so their cards never drift apart.
pub(crate) fn card_kind(
    has_files: bool,
    code_changed: bool,
    data: &result_card::TurnResultData,
    picture_ready: bool,
) -> Option<TurnCardKind> {
    let picture = data.has_any_picture();
    let full = (code_changed || data.ran_checks()) && !(picture && data.view && !data.saw_failure);
    if full {
        Some(TurnCardKind::Full)
    } else if data.reported && has_files {
        Some(TurnCardKind::Row)
    } else if data.reported && picture_ready {
        Some(TurnCardKind::PictureOnly)
    } else if data.background {
        // A background check needs a card to report on, changed files or not.
        Some(TurnCardKind::Row)
    } else if data.reported {
        None
    } else if picture_ready {
        Some(TurnCardKind::PictureOnly)
    } else if has_files {
        Some(TurnCardKind::Framed)
    } else {
        None
    }
}

/// Applies the latest-full rule: only the newest `Full` stays full; earlier ones keep a thin
/// checks-and-files row when they reported checks, else a files-only row.
pub(crate) fn final_card_kinds(
    facts: &[(Option<TurnCardKind>, bool)],
) -> Vec<Option<TurnCardKind>> {
    let latest_full = facts
        .iter()
        .rposition(|(kind, _)| *kind == Some(TurnCardKind::Full));
    facts
        .iter()
        .enumerate()
        .map(|(n, (kind, reported))| match kind {
            Some(TurnCardKind::Full) if Some(n) != latest_full => Some(if *reported {
                TurnCardKind::Row
            } else {
                TurnCardKind::Framed
            }),
            kind => *kind,
        })
        .collect()
}

/// The turn's saved working-tree changes anchored at one of its messages, newest anchor wins.
pub(crate) fn tree_in_turn<'a>(
    turn: &[Message],
    turn_files: &'a HashMap<Uuid, TurnChanges>,
) -> Option<(Uuid, &'a TurnChanges)> {
    if turn_files.is_empty() {
        return None;
    }
    for message in turn.iter().rev() {
        if let Some(changes) = turn_files.get(&message.id) {
            if !changes.files.is_empty() {
                return Some((message.id, changes));
            }
        }
    }
    None
}

/// The turn's automatic check run anchored at one of its messages, newest anchor wins.
pub(crate) fn turn_check_in_turn<'a>(
    turn: &[Message],
    turn_checks: &'a HashMap<Uuid, TurnCheckRun>,
) -> Option<&'a TurnCheckRun> {
    if turn_checks.is_empty() {
        return None;
    }
    turn.iter()
        .rev()
        .find_map(|message| turn_checks.get(&message.id))
}

/// The card of one finished turn and what its messages leave to it.
#[derive(Debug)]
pub(crate) struct TurnPlan {
    /// The turn's first and last message.
    start: usize,
    pub(crate) end: usize,
    pub(crate) kind: Option<TurnCardKind>,
    pub(crate) suppress_media: Vec<MediaKey>,
    pub(crate) hide_checks: bool,
    /// The final assistant reply holds only the checks block the card already shows.
    pub(crate) hidden_message: Option<Uuid>,
    /// Model that produced this turn, when its turn usage row matched.
    pub(crate) triggered_by: Option<(ProviderId, String, OffsetDateTime)>,
}

/// What a session keeps about its finished turns.
pub(crate) struct TurnCaches<'a> {
    pub changes: &'a mut ChangesCache,
    pub result_cards: &'a mut ResultCardCache,
    pub turn_files: &'a std::collections::HashMap<Uuid, TurnChanges>,
    /// Automatic complementary check runs of finished turns, keyed by anchor message.
    pub turn_checks: &'a std::collections::HashMap<Uuid, TurnCheckRun>,
    /// Tool calls whose background command has not ended.
    pub running: &'a std::collections::HashSet<String>,
}

impl TurnCaches<'_> {
    /// What the working tree showed for `turn` (Bash edits included), which beats what the edit
    /// tools reported; the latter is all a turn without a usable record has.
    fn tree(&self, turn: &[Message]) -> Option<(Uuid, &TurnChanges)> {
        tree_in_turn(turn, self.turn_files)
    }
}

type TurnFact = (
    usize,
    usize,
    Option<TurnCardKind>,
    bool,
    Option<(ProviderId, String, OffsetDateTime)>,
);

/// The finished turns of one session, in order.
#[derive(Default)]
pub(crate) struct TurnPlans(Vec<TurnPlan>);

impl TurnPlans {
    pub fn new(
        messages: &[Message],
        busy: bool,
        cwd: &Path,
        provider: ProviderId,
        turn_models: &[TurnModel],
        media: &MediaCache,
        caches: &mut TurnCaches<'_>,
    ) -> Self {
        let finished = finished_turns(messages, busy);
        let mut facts: Vec<TurnFact> = Vec::new();
        let mut state = xade_proof::CheckState::default();
        for (k, &(start, end)) in finished.iter().enumerate() {
            let turn = &messages[start..=end];
            let (has_files, code_changed) = match caches.tree(turn) {
                Some((_, c)) => (true, c.files.iter().any(|f| !is_docs_path(&f.path))),
                None => {
                    let edits = caches.changes.get(turn, cwd);
                    (
                        !edits.is_empty(),
                        edits.iter().any(|f| !is_docs_path(&f.path)),
                    )
                }
            };
            let turn_check = turn_check_in_turn(turn, caches.turn_checks);
            let data = caches.result_cards.get(
                turn,
                &mut state,
                cwd,
                provider,
                caches.running,
                turn_check,
            );
            let ran_checks = data.ran_checks();
            // A turn that ran checks keeps its row when a newer turn takes the full card.
            let reported = data.reported || data.background || ran_checks;
            let kind = card_kind(
                has_files,
                code_changed,
                data,
                data.picture_ready(media, CardMode::PictureOnly),
            );
            let end_at = messages[end].created_at;
            let next_end_at = finished
                .get(k + 1)
                .map(|&(_, next)| messages[next].created_at);
            let triggered_by = if ran_checks {
                turn_model_for(turn_models, end_at, next_end_at)
                    .map(|model| (model.provider_id, model.model_id.clone(), model.created_at))
            } else {
                None
            };
            facts.push((start, end, kind, reported, triggered_by));
        }
        let decisions: Vec<(Option<TurnCardKind>, bool)> = facts
            .iter()
            .map(|&(_, _, kind, reported, _)| (kind, reported))
            .collect();
        let kinds = final_card_kinds(&decisions);
        let mut turns = Vec::with_capacity(facts.len());
        for ((start, end, _, _, triggered_by), kind) in facts.into_iter().zip(kinds) {
            let turn = &messages[start..=end];
            let turn_check = turn_check_in_turn(turn, caches.turn_checks);
            let data =
                caches
                    .result_cards
                    .get_cached(turn, cwd, provider, caches.running, turn_check);
            let (suppress_media, hide_checks) = match kind {
                Some(TurnCardKind::Full) => (data.suppressed_media(media, CardMode::Full), true),
                Some(TurnCardKind::PictureOnly) => {
                    (data.suppressed_media(media, CardMode::PictureOnly), true)
                }
                Some(TurnCardKind::Row) => (Vec::new(), true),
                Some(TurnCardKind::Framed) => (Vec::new(), false),
                None => (Vec::new(), data.reported && !data.only_checks),
            };
            let hidden_message = if hide_checks && data.only_checks {
                turn.iter()
                    .rev()
                    .find(|m| m.role == Role::Assistant)
                    .map(|m| m.id)
            } else {
                None
            };
            turns.push(TurnPlan {
                start,
                end,
                kind,
                suppress_media,
                hide_checks,
                hidden_message,
                triggered_by,
            });
        }
        Self(turns)
    }

    /// The plan of the finished turn holding message `i`.
    pub fn of_message(&self, i: usize) -> Option<&TurnPlan> {
        let n = self.0.partition_point(|turn| turn.end < i);
        self.0.get(n).filter(|turn| turn.start <= i)
    }

    /// The plan of the turn message `i` ends, when it has a card.
    pub fn ending_at(&self, i: usize) -> Option<&TurnPlan> {
        self.of_message(i)
            .filter(|turn| turn.end == i && turn.kind.is_some())
    }

    /// The turns that end with a card.
    pub fn cards(&self) -> impl Iterator<Item = &TurnPlan> {
        self.0.iter().filter(|turn| turn.kind.is_some())
    }

    /// The end message of the newest turn that has a card.
    pub fn latest_card_end(&self) -> Option<usize> {
        self.0
            .iter()
            .rev()
            .find(|turn| turn.kind.is_some())
            .map(|turn| turn.end)
    }
}

/// The worktree line and controls of a Builder's card.
#[derive(Clone, Copy)]
pub(crate) struct WorktreeCard<'a> {
    pub handle: &'a str,
    pub landed_at: Option<OffsetDateTime>,
    pub exists: bool,
    pub latest: bool,
    pub idle: bool,
    pub landing: bool,
    pub removing: bool,
    pub error: Option<&'a str>,
}

/// Everything a turn's card reads.
pub(crate) struct TurnView<'a> {
    pub messages: &'a [Message],
    pub plan: &'a TurnPlan,
    pub cwd: &'a Path,
    pub provider: ProviderId,
    pub reviewers: &'a [(ProviderId, &'static str)],
    pub provider_names: &'a [(ProviderId, &'static str)],
    pub review_running: Option<ProviderId>,
    pub owner: ShaderOwner,
    pub checks_enabled: bool,
    pub shell_proxy_inactive: Option<xade_core::ShellProxyInactiveReason>,
    pub busy: bool,
    /// Check names triggered from the current card; they spin in place of their Run button.
    pub running_checks: &'a [String],
    /// The local check currently running on this card's row, if any.
    pub local_check_name: Option<&'a str>,
    /// A "run all checks" is in progress on the current card.
    pub run_all: bool,
    /// The current card's local check failure, shown under its expanded rows.
    pub local_check_error: Option<&'a crate::app::local_check::LocalCheckError>,
    /// Whether the session is idle and can send a visible agent prompt now.
    pub can_ask_agent: bool,
    /// Stored local check reruns applied to the current card.
    pub local_runs: &'a [xade_core::LocalCheckRun],
    /// Restored printed passes are waiting on the first tree print.
    pub checks_loading: bool,
    pub workspace_last_edit: Option<LastEdit>,
    pub app_started_at: OffsetDateTime,
    /// The Builder's worktree line, when this card belongs to a Builder with one.
    pub worktree: Option<WorktreeCard<'a>>,
}

/// What the user clicked in a card.
#[derive(Default)]
pub(crate) struct CardClick {
    review: Option<ProviderId>,
    /// A file of the working-tree comparison anchored at that message.
    tree_file: Option<(Uuid, usize)>,
    /// The edit calls of a file.
    edits: Option<Vec<String>>,
    action: Option<ResultCardAction>,
    /// The Builder's worktree line asked to land or remove it.
    land: bool,
    remove_worktree: bool,
}

impl CardClick {
    /// Whether it asks to show a review, which the Team feed leaves to the member's tab.
    pub fn shows_review(&self) -> bool {
        matches!(self.action, Some(ResultCardAction::ScrollReview(_)))
    }

    pub fn apply(self, vm: &mut SessionVm, ctx: &egui::Context) {
        if self.review.is_some() {
            vm.review_pick = self.review;
        }
        match self.action {
            Some(ResultCardAction::ScrollReview(id)) => vm.scroll_to_message = Some(id),
            Some(ResultCardAction::RunChecks) => vm.run_checks = true,
            Some(ResultCardAction::RunAll(requests)) => {
                let mut queue = std::collections::VecDeque::from(requests);
                if let Some(first) = queue.pop_front() {
                    vm.run_local_check = Some(first);
                    vm.run_all = Some(queue);
                }
            }
            Some(ResultCardAction::FixFailed { prompt }) => {
                if !vm.rewind.sending && !vm.rewind.busy {
                    vm.fix_failed = Some(prompt);
                }
            }
            Some(ResultCardAction::AskAgent { prompt, name }) => {
                vm.local_check_error = None;
                vm.ask_agent = Some((prompt, vec![name]));
            }
            Some(ResultCardAction::RunLocal {
                name,
                command,
                was_failed,
            }) => {
                vm.run_local_check = Some(crate::app::local_check::LocalCheckRequest {
                    name,
                    command,
                    was_failed,
                });
            }
            Some(ResultCardAction::CancelLocalCheck) => vm.cancel_local_check(),
            Some(ResultCardAction::OpenOutput(call_id)) => {
                if let Some(local_id) = call_id.strip_prefix("local:") {
                    let found = vm
                        .local_check_runs
                        .iter()
                        .find(|run| run.id == local_id)
                        .map(|run| (run.command.clone(), run.output.clone()))
                        .or_else(|| {
                            vm.turn_checks
                                .values()
                                .find(|run| run.id == local_id)
                                .map(|run| (run.command.clone(), run.output.clone()))
                        });
                    let Some((command, output)) = found else {
                        return;
                    };
                    let text = format!("$ {command}\n\n{output}");
                    crate::chat::checks::request_open_script(ctx, "output.txt".to_string(), text);
                    return;
                }
                let Some(result) = vm.messages.iter().find(|m| {
                    m.role == Role::ToolResult && m.tool_use_id.as_deref() == Some(call_id.as_str())
                }) else {
                    return;
                };
                let Some(command) = vm
                    .messages
                    .iter()
                    .find(|m| {
                        m.role == Role::ToolCall
                            && m.tool_use_id.as_deref() == Some(call_id.as_str())
                    })
                    .and_then(|call| {
                        let tool = call.tool_name.as_deref()?;
                        let payload = call.tool_payload_json.as_deref().unwrap_or_default();
                        check_command(tool, payload)
                            .or_else(|| call_command(tool, payload).map(|(command, _)| command))
                    })
                else {
                    return;
                };
                let text = format!("$ {command}\n\n{}", result.content_text);
                crate::chat::checks::request_open_script(ctx, "output.txt".to_string(), text);
            }
            None => {}
        }
        if let Some((anchor, n)) = self.tree_file {
            vm.open_turn_file(anchor, n);
        }
        if let Some(calls) = self.edits {
            vm.open_changes(&calls);
        }
        if self.land {
            vm.request_land = true;
        }
        if self.remove_worktree {
            vm.request_remove_worktree = true;
        }
    }

    fn is_some(&self) -> bool {
        self.review.is_some()
            || self.tree_file.is_some()
            || self.edits.is_some()
            || self.action.is_some()
            || self.land
            || self.remove_worktree
    }
}

/// Height of the Builder's one-line worktree note under its card row.
const WORKTREE_LINE_HEIGHT: f32 = 22.0;
/// One wrapped line of a land/remove result under it.
const WORKTREE_ERROR_LINE_HEIGHT: f32 = 17.0;

fn worktree_error_height(error: Option<&str>, width: f32) -> f32 {
    let Some(error) = error else {
        return 0.0;
    };
    let per_line = (width / 7.0).max(20.0);
    let lines = (error.chars().count() as f32 / per_line).ceil().max(1.0);
    4.0 + lines * WORKTREE_ERROR_LINE_HEIGHT
}

/// The trash button at the right end of a landed worktree line.
fn worktree_trash_button(ui: &mut egui::Ui, id: Uuid, label: &str, tip: &str) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
    let response = ui.interact(
        rect,
        egui::Id::unique(("worktree_remove", id)),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
    let active = response.hovered() || response.is_pointer_button_down_on() || response.has_focus();
    if active {
        ui.painter()
            .rect_filled(rect, radius, theme::glass(theme::bg_hover()));
    }
    // Not `border_strong`: it fades into the chat in the dark, custom and sunset themes.
    ui.painter().rect_stroke(
        rect,
        radius,
        egui::Stroke::new(1.0, theme::text_muted().gamma_multiply(0.75)),
        egui::StrokeKind::Inside,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    let glyph_color = if active {
        theme::text()
    } else {
        theme::text_muted()
    };
    controls::paint_centered_glyph(ui, rect, icons::TRASH, 13.0, glyph_color);
    let keyboard = response.has_focus()
        && ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    let clicked = response.clicked() || keyboard;
    if clicked {
        response.request_focus();
    }
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    let _ = response;
    clicked
}

fn show_worktree_line(
    ui: &mut egui::Ui,
    id: Uuid,
    end_at: OffsetDateTime,
    worktree: &WorktreeCard<'_>,
    click: &mut CardClick,
) {
    let tc = &crate::i18n::t().chat;
    let unlanded = worktree.landed_at.is_none_or(|landed| end_at > landed);
    let color = if unlanded {
        theme::warn()
    } else {
        theme::text_muted()
    };
    let width = ui.available_width().min(changes_summary::CARD_MAX_WIDTH);
    ui.allocate_ui_with_layout(
        egui::vec2(width, WORKTREE_LINE_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.add_space(changes_summary::CARD_ROW_PAD);
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::Vec2::splat(12.0), egui::Sense::hover());
            controls::paint_centered_glyph(ui, icon_rect, icons::FOLDER, 12.0, color);
            let text = if unlanded {
                (tc.worktree_in)(worktree.handle)
            } else {
                tc.worktree_landed.to_string()
            };
            let label = ui.add(
                egui::Label::new(egui::RichText::new(text).small().color(color)).selectable(false),
            );
            if !unlanded {
                let _ = label.on_hover_text(tc.worktree_landed_tip);
            }
            if worktree.latest && worktree.idle {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if unlanded {
                        let button = ui
                            .add_enabled(
                                !worktree.landing,
                                egui::Button::new(
                                    egui::RichText::new(tc.worktree_land_button).small(),
                                )
                                .corner_radius(theme::BUTTON_RADIUS),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if button.clicked() {
                            click.land = true;
                        }
                    } else if worktree.exists
                        && !worktree.removing
                        && worktree_trash_button(
                            ui,
                            id,
                            tc.worktree_remove_label,
                            tc.worktree_remove_tip,
                        )
                    {
                        click.remove_worktree = true;
                    }
                });
            }
        },
    );
    if worktree.latest {
        if let Some(error) = worktree.error {
            ui.horizontal(|ui| {
                ui.set_max_width(width);
                ui.add_space(changes_summary::CARD_ROW_PAD);
                ui.add(
                    egui::Label::new(egui::RichText::new(error).small().color(theme::danger()))
                        .wrap(),
                );
            });
        }
    }
}

impl TurnView<'_> {
    fn review_state(&self) -> ReviewState<'_> {
        let fallback = crate::i18n::t().windows.session_agent_fallback;
        if let Some(provider) = self.review_running {
            let name = self
                .reviewers
                .iter()
                .chain(self.provider_names)
                .find(|(id, _)| *id == provider)
                .map_or(fallback, |(_, name)| *name);
            return ReviewState::Running { provider, name };
        }
        let Some(review) = self.messages[self.plan.end + 1..]
            .iter()
            .take_while(|next| is_diff_review(next))
            .last()
        else {
            return ReviewState::Idle;
        };
        let name = review
            .provider_id
            .and_then(|id| self.provider_names.iter().find(|(p, _)| *p == id))
            .map_or(fallback, |(_, name)| *name);
        ReviewState::Done {
            name,
            message: review.id,
            stale: review.created_at < self.app_started_at
                || self
                    .workspace_last_edit
                    .and_then(|edited| edited.newest())
                    .is_some_and(|edited| review.created_at < edited),
        }
    }

    /// Draws the card as one row of the transcript; returns what was clicked.
    pub fn show(
        &self,
        ui: &mut egui::Ui,
        rows: &mut Rows<'_>,
        media: &MediaCache,
        caches: TurnCaches<'_>,
    ) -> Option<CardClick> {
        let kind = self.plan.kind?;
        let turn = &self.messages[self.plan.start..=self.plan.end];
        let id = turn.last()?.id;
        let TurnCaches {
            changes,
            result_cards,
            turn_files,
            turn_checks,
            running,
        } = caches;
        result_cards.set_shell_proxy_inactive(self.shell_proxy_inactive);
        let tree =
            tree_in_turn(turn, turn_files).map(|(anchor, changes)| (anchor, changes.files.len()));
        let file_count = match tree {
            Some((_, count)) => count,
            None => changes.get(turn, self.cwd).len(),
        };
        let turn_check = turn_check_in_turn(turn, turn_checks);
        let open = changes_summary::is_expanded(ui.ctx(), id);
        let show_all = changes_summary::shows_all(ui.ctx(), id);
        let result = match kind {
            TurnCardKind::Full => Some((
                CardMode::Full,
                result_cards.get_with_later(
                    turn,
                    &self.messages[self.plan.end + 1..],
                    self.local_runs,
                    self.cwd,
                    self.provider,
                    running,
                    turn_check,
                ),
            )),
            TurnCardKind::Row => Some((
                CardMode::Row,
                result_cards.get_cached(turn, self.cwd, self.provider, running, turn_check),
            )),
            TurnCardKind::PictureOnly => Some((
                CardMode::PictureOnly,
                result_cards.get_cached(turn, self.cwd, self.provider, running, turn_check),
            )),
            TurnCardKind::Framed => None,
        };
        let local_check_error = if kind == TurnCardKind::Full {
            self.local_check_error
        } else {
            None
        };
        let triggered_by = match &result {
            Some((CardMode::Full | CardMode::Row, _)) => self
                .plan
                .triggered_by
                .as_ref()
                .map(|(provider, model, at)| (*provider, model.as_str(), *at)),
            _ => None,
        };
        let end_at = self.messages[self.plan.end].created_at;
        let worktree = self
            .worktree
            .filter(|_| kind != TurnCardKind::PictureOnly || file_count > 0);
        let mut estimate = match result {
            Some((mode, data)) => result_card::row_estimate_with_error(
                Some(ui.ctx()),
                data,
                file_count,
                open,
                show_all,
                mode,
                media,
                local_check_error,
                self.can_ask_agent,
                triggered_by.is_some(),
                ui.available_width(),
            ),
            None => changes_summary::row_estimate(file_count, open, show_all),
        };
        if let Some(worktree) = worktree {
            estimate += WORKTREE_LINE_HEIGHT
                + if worktree.latest {
                    worktree_error_height(
                        worktree.error,
                        ui.available_width().min(changes_summary::CARD_MAX_WIDTH),
                    )
                } else {
                    0.0
                };
        }
        let spec = RowSpec {
            key: scroll_list::key((id, "changes")),
            estimate,
            force: false,
        };
        let mut click = CardClick::default();
        rows.row(ui, spec, |ui| {
            let tree_files: Option<Vec<FileChange>> = tree.map(|(anchor, _)| {
                turn_files
                    .get(&anchor)
                    .map(|changes| changes.files.iter().map(FileChange::from).collect())
                    .unwrap_or_default()
            });
            let (files, source) = match &tree_files {
                Some(list) => (list.as_slice(), Source::Tree),
                None => (changes.get(turn, self.cwd), Source::Edits),
            };
            row(ui, |ui| {
                let (file, review) = match result {
                    Some((mode, data)) => {
                        let review = if files.is_empty() || mode != CardMode::Full {
                            ReviewState::Idle
                        } else {
                            self.review_state()
                        };
                        // Nothing to hand over without files, and one review runs at a time.
                        let reviewers = if files.is_empty()
                            || (mode == CardMode::Row && self.review_running.is_some())
                        {
                            &[]
                        } else {
                            self.reviewers
                        };
                        let current = mode == CardMode::Full;
                        let card = result_card::show(
                            ui,
                            media,
                            CardView {
                                id,
                                data,
                                cwd: self.cwd,
                                workspace_last_edit: self.workspace_last_edit,
                                app_started_at: self.app_started_at,
                                files,
                                source,
                                reviewers,
                                review,
                                owner: self.owner,
                                mode,
                                checks_enabled: self.checks_enabled,
                                current,
                                busy: self.busy,
                                running_checks: if current { self.running_checks } else { &[] },
                                local_check_name: if current {
                                    self.local_check_name
                                } else {
                                    None
                                },
                                run_all: current && self.run_all,
                                local_check_error: if current {
                                    self.local_check_error
                                } else {
                                    None
                                },
                                can_ask_agent: self.can_ask_agent,
                                triggered_by,
                                checks_loading: self.checks_loading,
                            },
                        );
                        click.action = card.action;
                        (card.file, card.review)
                    }
                    None => {
                        // Any provider can review while none is reviewing.
                        let reviewers = match self.review_running {
                            None => self.reviewers,
                            Some(_) => &[],
                        };
                        let card = result_card::unmarked(ui, |ui| {
                            changes_summary::show_with_review(
                                ui, id, self.cwd, files, source, reviewers,
                            )
                        });
                        (card.file, card.review)
                    }
                };
                click.review = review;
                match (file, tree) {
                    (Some(n), Some((anchor, _))) => click.tree_file = Some((anchor, n)),
                    (Some(n), None) => click.edits = files.get(n).map(|f| f.calls.clone()),
                    (None, _) => {}
                }
                if let Some(worktree) = worktree {
                    result_card::unmarked(ui, |ui| {
                        show_worktree_line(ui, id, end_at, &worktree, &mut click);
                    });
                }
            })
        });
        ui.add_space(6.0);
        click.is_some().then_some(click)
    }
}

/// Whether the message at `i` ends a finished turn in the transcript: the next user message
/// follows, or it is the last one once idle. A guest's review follows its turn without ending or
/// splitting it.
pub(crate) fn turn_ends(messages: &[Message], i: usize, busy: bool) -> bool {
    !is_diff_review(&messages[i])
        && messages[i + 1..]
            .iter()
            .find(|n| !is_diff_review(n))
            .map_or(!busy, starts_card_turn)
}

/// Whether `m` begins a new turn: a steered user message joins the running turn instead.
pub(crate) fn starts_turn(m: &Message) -> bool {
    m.role == Role::User && xade_core::Delivery::of(m) != Some(xade_core::Delivery::Steered)
}

/// Whether `m` begins a new card turn: a user prompt, or the first message of an autonomous turn.
pub(crate) fn starts_card_turn(m: &Message) -> bool {
    starts_turn(m) || m.starts_turn
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::chat::turn_files::TurnFile;
    use std::path::PathBuf;
    use xade_core::SessionId;

    fn msg() -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id: SessionId::new(),
            seq: 0,
            role: Role::Assistant,
            content_text: String::new(),
            thinking_text: None,
            tool_name: None,
            tool_use_id: None,
            tool_payload_json: None,
            is_error: false,
            created_at: OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }
    }

    fn changes(name: &str) -> TurnChanges {
        TurnChanges {
            files: vec![TurnFile {
                path: PathBuf::from(format!("/tmp/{name}")),
                added: 1,
                removed: 0,
                old: String::new(),
                new: "x".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn tree_in_turn_picks_the_latest_anchor_with_files() {
        let first = msg();
        let later = msg();
        let mut files = HashMap::new();
        files.insert(first.id, changes("first.rs"));
        files.insert(later.id, changes("later.rs"));
        let turn = [first.clone(), later.clone()];
        let (anchor, found) = tree_in_turn(&turn, &files).unwrap();
        assert_eq!(anchor, later.id, "later anchor wins");
        assert_eq!(found.files[0].path, PathBuf::from("/tmp/later.rs"));

        let mut empty_later = HashMap::new();
        empty_later.insert(first.id, changes("first.rs"));
        empty_later.insert(later.id, TurnChanges::default());
        let (anchor, _) = tree_in_turn(&turn, &empty_later).unwrap();
        assert_eq!(anchor, first.id, "an empty later anchor is skipped");

        let other = msg();
        let mut other_turn = HashMap::new();
        other_turn.insert(other.id, changes("other.rs"));
        assert!(tree_in_turn(&turn, &other_turn).is_none());
        assert!(tree_in_turn(&turn, &HashMap::new()).is_none());
    }

    fn test_turn_messages(times: &[OffsetDateTime]) -> Vec<Message> {
        let mut out = Vec::new();
        for (i, &at) in times.iter().enumerate() {
            let mut user = msg();
            user.role = Role::User;
            user.content_text = format!("turn {i}");
            user.created_at = at - time::Duration::seconds(2);
            let mut assistant = msg();
            assistant.role = Role::Assistant;
            assistant.content_text =
                "done\n\n```checks\nfail | tests | Tests | cargo test\n```".into();
            assistant.created_at = at;
            out.push(user);
            out.push(assistant);
        }
        out
    }

    fn test_model(provider: ProviderId, model: &str, at: OffsetDateTime) -> TurnModel {
        TurnModel {
            provider_id: provider,
            model_id: model.into(),
            created_at: at,
        }
    }

    fn test_plans(messages: &[Message], models: &[TurnModel]) -> TurnPlans {
        let mut changes = crate::chat::changes_summary::ChangesCache::default();
        let mut cards = crate::chat::result_card::ResultCardCache::default();
        let turn_files = Default::default();
        let media = MediaCache::default();
        TurnPlans::new(
            messages,
            false,
            Path::new("/tmp"),
            ProviderId::Claude,
            models,
            &media,
            &mut TurnCaches {
                changes: &mut changes,
                result_cards: &mut cards,
                turn_files: &turn_files,
                turn_checks: &Default::default(),
                running: &Default::default(),
            },
        )
    }

    #[test]
    fn each_finished_turn_matches_its_own_model() {
        let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let (t1, t2) = (base, base + time::Duration::seconds(100));
        let messages = test_turn_messages(&[t1, t2]);
        let models = vec![
            test_model(
                ProviderId::Claude,
                "opus-4",
                t1 + time::Duration::seconds(1),
            ),
            test_model(
                ProviderId::Claude,
                "sonnet-4",
                t2 + time::Duration::seconds(1),
            ),
        ];
        let plans = test_plans(&messages, &models);
        assert_eq!(
            plans.of_message(0).unwrap().triggered_by,
            Some((
                ProviderId::Claude,
                "opus-4".into(),
                t1 + time::Duration::seconds(1)
            ))
        );
        assert_eq!(
            plans.of_message(2).unwrap().triggered_by,
            Some((
                ProviderId::Claude,
                "sonnet-4".into(),
                t2 + time::Duration::seconds(1)
            ))
        );

        let blank = vec![
            test_model(ProviderId::Claude, "  ", t1 + time::Duration::seconds(1)),
            test_model(
                ProviderId::Claude,
                "sonnet-4",
                t2 + time::Duration::seconds(1),
            ),
        ];
        let plans = test_plans(&messages, &blank);
        assert_eq!(plans.of_message(0).unwrap().triggered_by, None);
        assert_eq!(
            plans.of_message(2).unwrap().triggered_by,
            Some((
                ProviderId::Claude,
                "sonnet-4".into(),
                t2 + time::Duration::seconds(1)
            ))
        );
    }

    #[test]
    fn skipped_checks_never_get_a_triggered_by_model() {
        let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let mut messages = test_turn_messages(&[base]);
        messages.last_mut().unwrap().content_text =
            "done\n\n```checks\nskip | tests | Tests | cargo test\n```".into();
        let models = vec![test_model(
            ProviderId::Claude,
            "opus-4",
            base + time::Duration::seconds(1),
        )];
        let plans = test_plans(&messages, &models);
        assert_eq!(plans.of_message(0).unwrap().triggered_by, None);
    }

    #[test]
    fn a_follow_up_prompt_before_the_usage_row_still_matches() {
        let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let (t1, t2) = (base, base + time::Duration::seconds(100));
        let mut messages = test_turn_messages(&[t1]);
        let mut user = msg();
        user.role = Role::User;
        user.content_text = "follow up".into();
        user.created_at = t1 + time::Duration::seconds(5);
        let mut assistant = msg();
        assistant.role = Role::Assistant;
        assistant.content_text = "done\n\n```checks\nfail | tests | Tests | cargo test\n```".into();
        assistant.created_at = t2;
        messages.push(user);
        messages.push(assistant);
        let models = vec![
            test_model(
                ProviderId::Claude,
                "opus-4",
                t1 + time::Duration::seconds(10),
            ),
            test_model(
                ProviderId::Claude,
                "sonnet-4",
                t2 + time::Duration::seconds(10),
            ),
        ];
        let plans = test_plans(&messages, &models);
        assert_eq!(
            plans.of_message(0).unwrap().triggered_by,
            Some((
                ProviderId::Claude,
                "opus-4".into(),
                t1 + time::Duration::seconds(10)
            ))
        );
        assert_eq!(
            plans.of_message(2).unwrap().triggered_by,
            Some((
                ProviderId::Claude,
                "sonnet-4".into(),
                t2 + time::Duration::seconds(10)
            ))
        );
    }

    #[test]
    fn a_cancelled_turn_does_not_borrow_the_next_turns_model() {
        let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let (t1, t2) = (base, base + time::Duration::seconds(100));
        let messages = test_turn_messages(&[t1, t2]);
        let models = vec![test_model(ProviderId::Claude, "sonnet-4", t2)];
        let plans = test_plans(&messages, &models);
        assert_eq!(plans.of_message(0).unwrap().triggered_by, None);
        assert_eq!(
            plans.of_message(2).unwrap().triggered_by,
            Some((ProviderId::Claude, "sonnet-4".into(), t2))
        );
    }

    #[test]
    fn copied_fork_history_has_no_model_rows() {
        let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let times = [
            base,
            base + time::Duration::seconds(100),
            base + time::Duration::seconds(200),
        ];
        let messages = test_turn_messages(&times);
        let plans = test_plans(&messages, &[]);
        assert!(plans.0.iter().all(|plan| plan.triggered_by.is_none()));

        let new_only = vec![test_model(
            ProviderId::Codex,
            "gpt-5",
            times[2] + time::Duration::seconds(1),
        )];
        let plans = test_plans(&messages, &new_only);
        assert_eq!(plans.of_message(0).unwrap().triggered_by, None);
        assert_eq!(plans.of_message(2).unwrap().triggered_by, None);
        assert_eq!(
            plans.of_message(4).unwrap().triggered_by,
            Some((
                ProviderId::Codex,
                "gpt-5".into(),
                times[2] + time::Duration::seconds(1)
            ))
        );
    }

    #[test]
    fn rewind_prunes_removed_turn_models_and_keeps_the_rest() {
        let base = OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000);
        let times = [
            base,
            base + time::Duration::seconds(100),
            base + time::Duration::seconds(200),
        ];
        let mut messages = test_turn_messages(&times);
        let messages_before = messages.clone();
        let models = vec![
            test_model(
                ProviderId::Claude,
                "opus-4",
                times[0] + time::Duration::seconds(1),
            ),
            test_model(
                ProviderId::Claude,
                "sonnet-4",
                times[1] + time::Duration::seconds(1),
            ),
            test_model(
                ProviderId::Codex,
                "gpt-5",
                times[2] + time::Duration::seconds(1),
            ),
        ];
        let kept: std::collections::HashSet<Uuid> = messages[..2].iter().map(|m| m.id).collect();
        let retained = retained_turn_models(&messages_before, &kept, &models);
        assert_eq!(retained, vec![models[0].clone()]);

        // Rewind keeps the first turn, then a new turn completes with another model.
        messages.truncate(2);
        let new_at = base + time::Duration::seconds(500);
        messages.extend(test_turn_messages(&[new_at]));
        let mut models = retained;
        models.push(test_model(
            ProviderId::Claude,
            "opus-5",
            new_at + time::Duration::seconds(1),
        ));
        let plans = test_plans(&messages, &models);
        assert_eq!(
            plans.of_message(0).unwrap().triggered_by,
            Some((
                ProviderId::Claude,
                "opus-4".into(),
                times[0] + time::Duration::seconds(1)
            ))
        );
        assert_eq!(
            plans.of_message(2).unwrap().triggered_by,
            Some((
                ProviderId::Claude,
                "opus-5".into(),
                new_at + time::Duration::seconds(1)
            ))
        );
    }
}
