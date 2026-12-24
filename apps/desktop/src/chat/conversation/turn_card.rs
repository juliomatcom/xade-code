//! The card a finished turn ends with, shared by a chat and the Team feed.

use std::collections::HashMap;
use std::path::Path;

use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role};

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
    /// The result card: code changed. Only a session's latest such turn.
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
    let full = code_changed && !(picture && data.view && !data.saw_failure);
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
    turn_files
        .iter()
        .filter(|(_, changes)| !changes.files.is_empty())
        .filter_map(|(anchor, changes)| {
            let at = turn.iter().position(|m| m.id == *anchor)?;
            Some((at, *anchor, changes))
        })
        .max_by_key(|(at, ..)| *at)
        .map(|(_, anchor, changes)| (anchor, changes))
}

/// The card of one finished turn and what its messages leave to it.
#[derive(Debug)]
pub(crate) struct TurnPlan {
    /// The turn's first and last message.
    start: usize,
    pub(crate) end: usize,
    kind: Option<TurnCardKind>,
    pub(crate) suppress_media: Vec<MediaKey>,
    pub(crate) hide_checks: bool,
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
            // A background check keeps its row when a newer turn takes the full card.
            let reported = data.reported || data.background;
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
                None => (
                    Vec::new(),
                    data.reported && !result_card::reply_is_only_checks(turn),
                ),
            };
            turns.push(TurnPlan {
                start,
                end,
                kind,
                suppress_media,
                hide_checks,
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
    pub workspace_last_edit: Option<OffsetDateTime>,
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

    pub fn apply(self, vm: &mut SessionVm) {
        if self.review.is_some() {
            vm.review_pick = self.review;
        }
        match self.action {
            Some(ResultCardAction::ScrollReview(id)) => vm.scroll_to_message = Some(id),
            Some(ResultCardAction::RunChecks) => vm.run_checks = true,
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
        let tree: Option<(Uuid, Vec<FileChange>)> = caches
            .tree(turn)
            .map(|(anchor, c)| (anchor, c.files.iter().map(FileChange::from).collect()));
        let (files, source) = match &tree {
            Some((_, list)) => (list.as_slice(), Source::Tree),
            None => (caches.changes.get(turn, self.cwd), Source::Edits),
        };
        let open = changes_summary::is_expanded(ui.ctx(), id);
        let result = match kind {
            TurnCardKind::Full => Some(CardMode::Full),
            TurnCardKind::Row => Some(CardMode::Row),
            TurnCardKind::PictureOnly => Some(CardMode::PictureOnly),
            TurnCardKind::Framed => None,
        }
        .map(|mode| {
            (
                mode,
                caches
                    .result_cards
                    .get(turn, self.cwd, self.provider, caches.running),
            )
        });
        let spec = RowSpec {
            key: scroll_list::key((id, "changes")),
            estimate: match result {
                Some((mode, data)) => {
                    result_card::row_estimate(data, files.len(), open, mode, media)
                }
                None => changes_summary::row_estimate(files.len(), open),
            },
            force: false,
        };
        let mut click = CardClick::default();
        rows.row(ui, spec, |ui| {
            row(ui, |ui| {
                let (file, review) = match result {
                    Some((mode, data)) => {
                        let review = match mode {
                            CardMode::Full => self.review_state(),
                            CardMode::Row | CardMode::PictureOnly => ReviewState::Idle,
                        };
                        // Nothing to hand over without files, and one review runs at a time.
                        let reviewers = if mode == CardMode::Row
                            && (files.is_empty() || self.review_running.is_some())
                        {
                            &[]
                        } else {
                            self.reviewers
                        };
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
                                current: mode == CardMode::Full,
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
                match (file, &tree) {
                    (Some(n), Some((anchor, _))) => click.tree_file = Some((*anchor, n)),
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
