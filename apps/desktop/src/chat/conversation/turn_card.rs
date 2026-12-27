//! The card a finished turn ends with, shared by a chat and the Team feed.

use std::collections::HashMap;
use std::path::Path;

use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role};
use xade_proof::{call_command, check_command, LastEdit};

use super::{is_diff_review, row};
use crate::app::SessionVm;
use crate::chat::changes_summary::{self, ChangesCache, FileChange, ReviewState, Source};
use crate::chat::media::{MediaCache, MediaKey};
use crate::chat::result_card::{self, CardMode, CardView, ResultCardAction, ResultCardCache};
use crate::chat::shader::ShaderOwner;
use crate::chat::turn_files::TurnChanges;
use crate::ui::scroll_list::{self, RowSpec, Rows};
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
}

/// What a session keeps about its finished turns.
pub(crate) struct TurnCaches<'a> {
    pub changes: &'a mut ChangesCache,
    pub result_cards: &'a mut ResultCardCache,
    pub turn_files: &'a std::collections::HashMap<Uuid, TurnChanges>,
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

/// The finished turns of one session, in order.
#[derive(Default)]
pub(crate) struct TurnPlans(Vec<TurnPlan>);

impl TurnPlans {
    pub fn new(
        messages: &[Message],
        busy: bool,
        cwd: &Path,
        provider: ProviderId,
        media: &MediaCache,
        caches: &mut TurnCaches<'_>,
    ) -> Self {
        let mut facts: Vec<(usize, usize, Option<TurnCardKind>, bool)> = Vec::new();
        for (start, end) in finished_turns(messages, busy) {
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
            let data = caches.result_cards.get(turn, cwd, provider, caches.running);
            // A turn that ran checks keeps its row when a newer turn takes the full card.
            let reported = data.reported || data.background || data.ran_checks();
            let kind = card_kind(
                has_files,
                code_changed,
                data,
                data.picture_ready(media, CardMode::PictureOnly),
            );
            facts.push((start, end, kind, reported));
        }
        let decisions: Vec<(Option<TurnCardKind>, bool)> = facts
            .iter()
            .map(|&(_, _, kind, reported)| (kind, reported))
            .collect();
        let kinds = final_card_kinds(&decisions);
        let mut turns = Vec::with_capacity(facts.len());
        for ((start, end, _, _), kind) in facts.into_iter().zip(kinds) {
            let turn = &messages[start..=end];
            let data = caches.result_cards.get(turn, cwd, provider, caches.running);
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
    pub busy: bool,
    /// Check names triggered from the current card; they spin in place of their Run button.
    pub running_checks: &'a [String],
    /// The local check currently running on this card's row, if any.
    pub local_check_name: Option<&'a str>,
    /// Stored local check reruns applied to the current card.
    pub local_runs: &'a [xade_core::LocalCheckRun],
    /// Restored printed passes are waiting on the first tree print.
    pub checks_loading: bool,
    pub workspace_last_edit: Option<LastEdit>,
    pub app_started_at: OffsetDateTime,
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
            Some(ResultCardAction::FixFailed { prompt, names }) => {
                vm.fix_failed = Some((prompt, names));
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
                    let Some(run) = vm
                        .local_check_runs
                        .iter()
                        .find(|run| run.id == local_id)
                        .cloned()
                    else {
                        return;
                    };
                    let text = format!("$ {}\n\n{}", run.command, run.output);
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
    }

    fn is_some(&self) -> bool {
        self.review.is_some()
            || self.tree_file.is_some()
            || self.edits.is_some()
            || self.action.is_some()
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
            running,
        } = caches;
        let tree =
            tree_in_turn(turn, turn_files).map(|(anchor, changes)| (anchor, changes.files.len()));
        let file_count = match tree {
            Some((_, count)) => count,
            None => changes.get(turn, self.cwd).len(),
        };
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
                ),
            )),
            TurnCardKind::Row => Some((
                CardMode::Row,
                result_cards.get(turn, self.cwd, self.provider, running),
            )),
            TurnCardKind::PictureOnly => Some((
                CardMode::PictureOnly,
                result_cards.get(turn, self.cwd, self.provider, running),
            )),
            TurnCardKind::Framed => None,
        };
        let spec = RowSpec {
            key: scroll_list::key((id, "changes")),
            estimate: match result {
                Some((mode, data)) => {
                    result_card::row_estimate(data, file_count, open, show_all, mode, media)
                }
                None => changes_summary::row_estimate(file_count, open, show_all),
            },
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
}
