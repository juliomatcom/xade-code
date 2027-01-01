//! The live result card after a finished turn: what its checks did, an optional
//! before/after preview, the files it changed and the next-step buttons.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use egui::{RichText, TextStyle};
use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role, ShellProxyInactiveReason, TurnCheckRun};
use xade_proof::{
    parse_checks, starts_with_ci, CheckDir, CheckRow, CheckStatus, ChecksBlock, LastEdit,
};

use crate::chat::changes_summary::{self, FileChange, ReviewState, Source};
use crate::chat::checks;
use crate::chat::conversation::{mark_column, xade_symbol, AVATAR};
use crate::chat::media::{MediaCache, MediaKey, MediaState, Zoom};
use crate::chat::rich::blocks::{RichBlock, RichBlocksCache};
use crate::chat::shader::ShaderOwner;
use crate::chat::vessel;
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::windows::preview::PreviewContent;

/// A pair of screenshots the assistant labelled before and after its change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeforeAfter {
    pub before: MediaKey,
    pub after: MediaKey,
    pub before_title: String,
    pub after_title: String,
}

/// Everything the result card needs from one finished turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnResultData {
    pub checks: Vec<CheckRow>,
    /// A background command has a row, so the turn needs a card to report on.
    pub background: bool,
    /// Valid reported rows cut by the parser cap.
    pub checks_cut: usize,
    /// Why this session's shell wrapper is inactive, when it is. Shown on checks cards.
    pub shell_proxy_inactive: Option<ShellProxyInactiveReason>,
    /// The model marked the turn with the `view` marker (and no check lines).
    pub view: bool,
    /// The model marked the turn with the `off` marker.
    pub checks_off: bool,
    /// The turn's reply has a checks report.
    pub reported: bool,
    /// The turn's final assistant reply holds nothing but its checks block.
    pub only_checks: bool,
    /// Xade observed a shell check fail in the turn.
    pub saw_failure: bool,
    pub before_after: Option<BeforeAfter>,
    /// `(key, title, svg source)` of the last image or SVG the turn showed.
    pub last_visual: Option<(MediaKey, String, Option<String>)>,
    /// `(key, title)` of the last real raster image the turn showed, even if an SVG came later.
    pub last_picture: Option<(MediaKey, String)>,
}

fn is_real_picture(key: &MediaKey) -> bool {
    match key {
        MediaKey::Svg(_) => false,
        MediaKey::File(path) => !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg")),
        MediaKey::Url(url) => {
            let path = url.split(['?', '#']).next().unwrap_or(url);
            !path.to_ascii_lowercase().ends_with(".svg")
        }
        _ => true,
    }
}

impl TurnResultData {
    /// Whether any check of the turn ran: skipped rows and passes Xade never observed don't count.
    pub(crate) fn ran_checks(&self) -> bool {
        self.checks.iter().any(|row| match row.status {
            CheckStatus::NotRun => false,
            CheckStatus::NotConfirmed => row.output_call.is_some(),
            _ => true,
        })
    }

    /// The latest end time of a local rerun shown on this card.
    pub(crate) fn last_updated(&self) -> Option<OffsetDateTime> {
        self.checks
            .iter()
            .filter(|row| {
                row.output_call
                    .as_deref()
                    .is_some_and(|call| call.starts_with("local:"))
            })
            .filter_map(|row| row.ended_at)
            .max()
    }

    /// The Before/After pair when both are real image files, never SVG drawings.
    pub fn shown_before_after(&self) -> Option<&BeforeAfter> {
        self.before_after
            .as_ref()
            .filter(|ba| is_real_picture(&ba.before) && is_real_picture(&ba.after))
    }

    /// The last real raster image, even when a later SVG became `last_visual`.
    pub fn shown_last_visual(&self) -> Option<(&MediaKey, &str)> {
        self.last_picture
            .as_ref()
            .filter(|(key, _)| is_real_picture(key))
            .map(|(key, title)| (key, title.as_str()))
    }

    pub fn has_picture(&self) -> bool {
        self.shown_before_after().is_some() || self.shown_last_visual().is_some()
    }

    /// Whether a picture-only card has a picture (SVGs allowed).
    pub fn has_any_picture(&self) -> bool {
        self.before_after.is_some() || self.last_visual.is_some()
    }

    /// Pictures a card draws (or will draw) in its area; the message body skips these while the
    /// card is open. A failed picture and a ready picture too small for a card stay in the message.
    pub fn suppressed_media(&self, media: &MediaCache, mode: CardMode) -> Vec<MediaKey> {
        if let Some(ba) = picture_pair(self, mode) {
            // A pair too small for the card is no picture at all: both sides stay in the message.
            if let Some(size) =
                ready_key_size(media, &ba.after).or_else(|| ready_key_size(media, &ba.before))
            {
                if !fits_card(size) {
                    return Vec::new();
                }
            }
            return [&ba.before, &ba.after]
                .into_iter()
                .filter(|key| !is_failed(media, key) && !is_tiny_ready(media, key))
                .cloned()
                .collect();
        }
        single_picture(self, mode)
            .filter(|(key, ..)| !is_failed(media, key) && !is_tiny_ready(media, key))
            .map(|(key, ..)| vec![key])
            .unwrap_or_default()
    }

    /// Whether the picture the card would draw is ready and big enough.
    pub fn picture_ready(&self, media: &MediaCache, mode: CardMode) -> bool {
        card_picture_size(media, self, mode).is_some()
    }
}

fn is_failed(media: &MediaCache, key: &MediaKey) -> bool {
    matches!(media.state(key, false), Some(MediaState::Failed(_)))
}

/// The raw size of a ready picture, however small.
fn ready_key_size(media: &MediaCache, key: &MediaKey) -> Option<egui::Vec2> {
    match media.state(key, false) {
        Some(MediaState::Ready { size, .. }) => Some(size.max(egui::vec2(1.0, 1.0))),
        _ => None,
    }
}

/// Whether a ready picture is big enough to draw in a card.
fn fits_card(size: egui::Vec2) -> bool {
    size.x >= PICTURE_MIN_WIDTH && size.y >= PICTURE_MIN_HEIGHT
}

/// The ready size a card may draw for `data` and `mode`: a pair uses After's size, else the side
/// that is ready; anything under 240x120 points is left to the message.
fn card_picture_size(
    media: &MediaCache,
    data: &TurnResultData,
    mode: CardMode,
) -> Option<egui::Vec2> {
    let size = if let Some(ba) = picture_pair(data, mode) {
        ready_key_size(media, &ba.after).or_else(|| ready_key_size(media, &ba.before))
    } else {
        single_picture(data, mode).and_then(|(key, ..)| ready_key_size(media, &key))
    }?;
    fits_card(size).then_some(size)
}

/// Whether `key` is a ready picture too small for a card, so it stays in its message.
fn is_tiny_ready(media: &MediaCache, key: &MediaKey) -> bool {
    ready_key_size(media, key).is_some_and(|size| !fits_card(size))
}

/// The Before/After pair a mode draws, never for a checks-only row.
fn picture_pair(data: &TurnResultData, mode: CardMode) -> Option<&BeforeAfter> {
    match mode {
        CardMode::Full => data.shown_before_after(),
        CardMode::Row => None,
        CardMode::PictureOnly => data.before_after.as_ref(),
    }
}

/// The single picture a mode draws as `(key, title, svg source)`.
fn single_picture(
    data: &TurnResultData,
    mode: CardMode,
) -> Option<(MediaKey, String, Option<String>)> {
    match mode {
        CardMode::Full => data
            .shown_last_visual()
            .map(|(key, title)| (key.clone(), title.to_string(), None)),
        CardMode::Row => None,
        CardMode::PictureOnly => data
            .last_visual
            .as_ref()
            .map(|(key, title, source)| (key.clone(), title.clone(), source.clone())),
    }
}

/// Whether the turn's final assistant reply holds nothing but its checks block.
fn reply_is_only_checks(turn: &[Message]) -> bool {
    let Some(reply) = turn.iter().rev().find(|m| m.role == Role::Assistant) else {
        return false;
    };
    let text = reply.content_text.as_str();
    let mut cache = RichBlocksCache::default();
    let mut saw_checks = false;
    for block in cache.blocks(reply.id, text) {
        match block.view(text) {
            RichBlock::Checks { .. } => saw_checks = true,
            RichBlock::Markdown(markdown) if markdown.trim().is_empty() => {}
            _ => return false,
        }
    }
    saw_checks
}

/// What the user clicked on the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultCardAction {
    /// Scroll the transcript to a finished review message.
    ScrollReview(Uuid),
    /// Run the checks once for this turn.
    RunChecks,
    /// Run these checks locally, one after another.
    RunAll(Vec<crate::app::local_check::LocalCheckRequest>),
    /// Draft a prompt asking the model to fix the failed checks into the composer.
    FixFailed { prompt: String },
    /// Send a visible message asking the agent to run one check that could not run locally.
    AskAgent { prompt: String, name: String },
    /// Run one check command locally in the session folder.
    RunLocal {
        name: String,
        command: String,
        was_failed: bool,
    },
    /// Cancel the session's running local check.
    CancelLocalCheck,
    /// Open the output of a check's tool call.
    OpenOutput(String),
}

type CardKey = (Uuid, usize, Option<(String, time::OffsetDateTime)>);

type MergedKey = (
    CardKey,
    Option<(Uuid, usize)>,
    usize,
    Option<(String, time::OffsetDateTime)>,
);

fn card_key(turn: &[Message], turn_check: Option<&TurnCheckRun>) -> Option<CardKey> {
    let last = turn.last()?;
    Some((
        last.id,
        turn.len(),
        turn_check.map(|run| (run.id.clone(), run.ended_at)),
    ))
}

struct CachedCard {
    data: TurnResultData,
    state_before: xade_proof::CheckState,
    state_after: xade_proof::CheckState,
}

/// Per-turn result data, keyed by `(last message id, turn len, turn check id)`, plus the
/// incremental check state before and after each turn and the current Full card's data after
/// later turns' reruns.
#[derive(Default)]
pub struct ResultCardCache {
    cards: HashMap<CardKey, CachedCard>,
    latest_merged: Option<(MergedKey, xade_proof::CheckState, TurnResultData)>,
    shell_proxy_inactive: Option<ShellProxyInactiveReason>,
}

static EMPTY: TurnResultData = TurnResultData {
    checks: Vec::new(),
    background: false,
    checks_cut: 0,
    shell_proxy_inactive: None,
    view: false,
    checks_off: false,
    reported: false,
    only_checks: false,
    saw_failure: false,
    before_after: None,
    last_visual: None,
    last_picture: None,
};

impl ResultCardCache {
    #[cfg(test)]
    pub(crate) fn cached_len(&self) -> usize {
        self.cards.len()
    }

    /// Updates the session's shell-wrapper status on every cached card.
    pub fn set_shell_proxy_inactive(&mut self, reason: Option<ShellProxyInactiveReason>) {
        if self.shell_proxy_inactive == reason {
            return;
        }
        self.shell_proxy_inactive = reason;
        for entry in self.cards.values_mut() {
            entry.data.shell_proxy_inactive = reason;
        }
        if let Some((_, _, data)) = &mut self.latest_merged {
            data.shell_proxy_inactive = reason;
        }
    }

    /// The result data of a finished `turn`, computed once and advancing `state` through the
    /// turn. `running` holds the tool calls whose background command has not ended.
    #[allow(clippy::too_many_arguments)]
    pub fn get(
        &mut self,
        turn: &[Message],
        state: &mut xade_proof::CheckState,
        cwd: &Path,
        provider: ProviderId,
        running: &HashSet<String>,
        turn_check: Option<&TurnCheckRun>,
    ) -> &TurnResultData {
        let Some(key) = card_key(turn, turn_check) else {
            return &EMPTY;
        };
        let reusable = self
            .cards
            .get(&key)
            .is_some_and(|entry| entry.state_before == *state);
        if !reusable {
            let state_before = state.clone();
            let mut state_after = state.clone();
            let mut data =
                extract_with_state(turn, &mut state_after, cwd, provider, running, turn_check);
            data.shell_proxy_inactive = self.shell_proxy_inactive;
            self.cards.insert(
                key.clone(),
                CachedCard {
                    data,
                    state_before,
                    state_after,
                },
            );
            self.latest_merged = None;
        }
        let Some(entry) = self.cards.get(&key) else {
            return &EMPTY;
        };
        *state = entry.state_after.clone();
        &entry.data
    }

    /// The result data of `turn` when it was already computed by [`get`](Self::get).
    pub fn get_cached(
        &mut self,
        turn: &[Message],
        cwd: &Path,
        provider: ProviderId,
        running: &HashSet<String>,
        turn_check: Option<&TurnCheckRun>,
    ) -> &TurnResultData {
        let Some(key) = card_key(turn, turn_check) else {
            return &EMPTY;
        };
        if !self.cards.contains_key(&key) {
            let mut state = xade_proof::CheckState::default();
            self.get(turn, &mut state, cwd, provider, running, turn_check);
        }
        self.cards.get(&key).map_or(&EMPTY, |entry| &entry.data)
    }

    /// Like [`get`](Self::get), then applies check runs and reports from `later` turns and
    /// `local_runs`, so a rerun of the same check changes the current Full card's rows in place.
    #[allow(clippy::too_many_arguments)]
    pub fn get_with_later(
        &mut self,
        turn: &[Message],
        later: &[Message],
        local_runs: &[xade_core::LocalCheckRun],
        cwd: &Path,
        provider: ProviderId,
        running: &HashSet<String>,
        turn_check: Option<&TurnCheckRun>,
    ) -> &TurnResultData {
        if turn.is_empty() {
            return &EMPTY;
        }
        let Some(key) = card_key(turn, turn_check) else {
            return &EMPTY;
        };
        if !self.cards.contains_key(&key) {
            let mut state = xade_proof::CheckState::default();
            self.get(turn, &mut state, cwd, provider, running, turn_check);
        }
        if later.is_empty() && local_runs.is_empty() {
            return self.cards.get(&key).map_or(&EMPTY, |entry| &entry.data);
        }
        let merged_key = (
            key.clone(),
            later.last().map(|m| (m.id, later.len())),
            local_runs.len(),
            local_runs.last().map(|r| (r.id.clone(), r.ended_at)),
        );
        let state_after = self
            .cards
            .get(&key)
            .map(|entry| entry.state_after.clone())
            .unwrap_or_default();
        let cached = self
            .latest_merged
            .as_ref()
            .is_some_and(|(at, state, _)| *at == merged_key && *state == state_after);
        if !cached {
            let mut merged = self
                .cards
                .get(&key)
                .map(|entry| entry.data.clone())
                .unwrap_or_default();
            merged.shell_proxy_inactive = self.shell_proxy_inactive;
            let mut later_state = state_after.clone();
            xade_proof::apply_later_turns(
                &mut merged.checks,
                turn.last().map(|m| m.created_at),
                later,
                local_runs,
                provider,
                running,
                cwd,
                &mut later_state,
            );
            merged.saw_failure = merged
                .checks
                .iter()
                .any(|row| row.status == CheckStatus::Failed);
            self.latest_merged = Some((merged_key, state_after, merged));
        }
        self.latest_merged
            .as_ref()
            .map_or(&EMPTY, |(_, _, data)| data)
    }
}

/// Card layout mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardMode {
    /// Picture, checks and files.
    Full,
    /// Checks and files; the picture stays in its message.
    Row,
    /// Picture and files, for `view` and visual turns.
    PictureOnly,
}

impl CardMode {
    fn has_checks(self) -> bool {
        matches!(self, Self::Full | Self::Row)
    }
}

#[allow(clippy::too_many_arguments)]
fn drawer_height(
    data: &TurnResultData,
    files: usize,
    show_all: bool,
    mode: CardMode,
    can_ask_agent: bool,
    error_height: f32,
    has_triggered_by: bool,
) -> f32 {
    let (checks_rows, checks_cut) = if mode.has_checks() {
        (data.checks.len(), data.checks_cut)
    } else {
        (0, 0)
    };
    let has_checks = checks_rows > 0 || checks_cut > 0;
    let has_files = files > 0;
    let has_error = error_height > 0.0;
    let has_folders = mode.has_checks() && footer_folders_visible(data);
    let show_triggered = has_triggered_by && mode.has_checks();
    let show_updated = mode.has_checks() && data.last_updated().is_some();
    let has_footer = has_folders || show_triggered || show_updated;
    if !has_checks && !has_files && !has_error && !has_footer {
        return 0.0;
    }
    let mut height = changes_summary::CARD_EXPANDED_TOP + changes_summary::CARD_EXPANDED_BOTTOM;
    if has_checks || has_error {
        height += checks_expanded_height(checks_rows, checks_cut);
    }
    if !has_error && mode == CardMode::Full && can_ask_agent {
        if let Some(last_failed) = data
            .checks
            .iter()
            .rposition(|row| row.status == CheckStatus::Failed)
        {
            height += checks::action_row_block_height(last_failed + 1 < data.checks.len());
        }
    }
    height += error_height;
    if has_checks && has_files {
        height += CHECKS_FILES_DIVIDER;
    }
    if has_files {
        height += changes_summary::files_expanded_height(files, show_all);
    }
    if has_footer {
        if has_checks || has_files || has_error {
            height += CHECKS_FILES_DIVIDER;
        }
        if has_folders || show_triggered {
            height += TRIGGERED_BY_HEIGHT;
        }
        if show_updated {
            height += LAST_UPDATED_HEIGHT;
        }
    }
    height
}

/// Row estimate for the virtualized transcript: the new 42 px row, the picture cap and
/// expanded checks/files under the same arrow. Closed by default; matches the drawn heights.
#[cfg(test)]
pub fn row_estimate(
    data: &TurnResultData,
    files: usize,
    open: bool,
    show_all: bool,
    mode: CardMode,
    media: &MediaCache,
) -> f32 {
    row_estimate_with_error(
        None, data, files, open, show_all, mode, media, None, true, false, 0.0,
    )
}

/// Like [`row_estimate`], also counting the current card's local check error and its button.
#[allow(clippy::too_many_arguments)]
pub fn row_estimate_with_error(
    ctx: Option<&egui::Context>,
    data: &TurnResultData,
    files: usize,
    open: bool,
    show_all: bool,
    mode: CardMode,
    media: &MediaCache,
    local_check_error: Option<&crate::app::local_check::LocalCheckError>,
    can_ask_agent: bool,
    has_triggered_by: bool,
    width: f32,
) -> f32 {
    let row_present = mode.has_checks() || files > 0;
    let mut height = if row_present {
        changes_summary::CARD_ROW_HEIGHT
    } else {
        0.0
    };
    if data.picture_ready(media, mode) {
        height += PICTURE_MAX_HEIGHT;
    }
    height += card_vessel_height(data, mode);
    if open && row_present {
        let content_width = drawer_content_width(width);
        let can_fix_failed = can_ask_agent
            && mode == CardMode::Full
            && data
                .checks
                .iter()
                .any(|row| row.status == CheckStatus::Failed);
        let error_followed_by_row = local_check_error.is_some_and(|error| {
            data.checks
                .iter()
                .position(|row| row.name == error.name)
                .is_some_and(|index| index + 1 < data.checks.len())
        });
        let error_height = match (ctx, local_check_error) {
            (Some(ctx), Some(error)) => crate::chat::checks::local_check_error_block_height(
                ctx,
                error,
                can_ask_agent && mode == CardMode::Full,
                can_fix_failed,
                error_followed_by_row,
                content_width,
            ),
            _ => 0.0,
        };
        height += drawer_height(
            data,
            files,
            show_all,
            mode,
            can_ask_agent,
            error_height,
            has_triggered_by,
        );
    }
    height
}

/// The text width inside a card's expanded drawer for a transcript `available_width`.
fn drawer_content_width(available_width: f32) -> f32 {
    (available_width.min(changes_summary::CARD_MAX_WIDTH)
        - AVATAR
        - 9.0
        - 2.0 * changes_summary::CARD_ROW_PAD)
        .max(1.0)
}

/// The room between the expanded checks and files, with the line in its middle.
const CHECKS_FILES_DIVIDER: f32 = 13.0;
/// The fixed row heights of the folder, "Triggered by" and "Last updated" footer lines.
const CHECK_DIR_HEIGHT: f32 = 18.0;
const TRIGGERED_BY_HEIGHT: f32 = 18.0;
const LAST_UPDATED_HEIGHT: f32 = 16.0;
/// The folder-row icon size and the gap after it.
const CHECK_DIR_ICON: f32 = 12.0;
const CHECK_DIR_GAP: f32 = 4.0;
/// The fixed room under the single card vessel, open or closed.
const VESSEL_BOTTOM_MARGIN: f32 = 6.0;

/// The height of the card's single bottom vessel, carried open or closed by a Full card with
/// checks (nothing for picture-only or checks-only rows without checks).
fn card_vessel_height(data: &TurnResultData, mode: CardMode) -> f32 {
    if mode == CardMode::Full && vessel::enabled() && !data.checks.is_empty() {
        vessel::space() + VESSEL_BOTTOM_MARGIN
    } else {
        0.0
    }
}

/// The aggregate vessel proportions: confirmed passes fill green from the left, failures fill red
/// after them, every other row (and any loading or running row) leaves its share empty.
fn card_vessel_state(
    rows: &[CheckRow],
    workspace_last_edit: Option<LastEdit>,
    app_started_at: OffsetDateTime,
    checks_loading: bool,
    running_checks: &[String],
) -> vessel::VesselTargets {
    let total = rows.len();
    if total == 0 {
        return vessel::VesselTargets {
            green_end: 0.0,
            fill_end: 0.0,
        };
    }
    let mut passed = 0usize;
    let mut failed = 0usize;
    for row in rows {
        let is_loading = checks::check_loading(row, checks_loading, app_started_at);
        let shown = row.shown_status(workspace_last_edit, app_started_at);
        let is_in_progress = !is_loading && checks::check_in_progress(row, shown, running_checks);
        if is_loading || is_in_progress {
            continue;
        }
        match shown {
            CheckStatus::Failed => failed += 1,
            CheckStatus::Passed if row.wrong_checkout.is_some() => {}
            CheckStatus::Passed => passed += 1,
            CheckStatus::NotRun
            | CheckStatus::OutOfDate
            | CheckStatus::NotConfirmed
            | CheckStatus::PassedReported
            | CheckStatus::Ran
            | CheckStatus::Stopped
            | CheckStatus::Running => {}
        }
    }
    let total = total as f32;
    vessel::VesselTargets {
        green_end: passed as f32 / total,
        fill_end: (passed + failed) as f32 / total,
    }
}

/// The hairline under the open card's closed row and between its checks and files.
fn divider_color() -> egui::Color32 {
    let [r, g, b, a] = theme::text().to_srgba_unmultiplied();
    egui::Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * 0.15).round() as u8)
}

fn checks_expanded_height(rows: usize, cut: usize) -> f32 {
    let mut height = 4.0 + rows as f32 * 22.0;
    if cut > 0 {
        height += 2.0 + 16.0;
    }
    height
}

#[cfg(test)]
fn extract(
    turn: &[Message],
    cwd: &Path,
    provider: ProviderId,
    running: &HashSet<String>,
) -> TurnResultData {
    let mut state = xade_proof::CheckState::default();
    extract_with_state(turn, &mut state, cwd, provider, running, None)
}

fn extract_with_state(
    turn: &[Message],
    state: &mut xade_proof::CheckState,
    cwd: &Path,
    provider: ProviderId,
    running: &HashSet<String>,
    turn_check: Option<&TurnCheckRun>,
) -> TurnResultData {
    let summary = xade_proof::evaluate_block(
        turn,
        provider,
        running,
        extract_checks_report(turn),
        cwd,
        state,
        turn_check,
    );
    let only_checks = reply_is_only_checks(turn);
    let (before_after, last_visual, last_picture) = visuals(turn, cwd);
    TurnResultData {
        checks: summary.checks,
        background: summary.background,
        checks_cut: summary.checks_cut,
        shell_proxy_inactive: None,
        view: summary.view,
        checks_off: summary.checks_off,
        reported: summary.reported,
        only_checks,
        saw_failure: summary.saw_failure,
        before_after,
        last_visual,
        last_picture,
    }
}

/// The markers and checks report of the turn's final assistant reply.
fn extract_checks_report(turn: &[Message]) -> Option<ChecksBlock> {
    let mut cache = RichBlocksCache::default();
    for m in turn.iter().filter(|m| m.role == Role::Assistant).rev() {
        let text = m.content_text.as_str();
        let blocks = cache.blocks(m.id, text);
        for block in blocks.iter().rev() {
            if let RichBlock::Checks { source } = block.view(text) {
                if let Some(block) = parse_checks(source) {
                    return Some(block);
                }
            }
        }
    }
    None
}

/// The turn's before/after pair, its last visual and its last real picture; see `TurnResultData`.
type Visuals = (
    Option<BeforeAfter>,
    Option<(MediaKey, String, Option<String>)>,
    Option<(MediaKey, String)>,
);

fn visuals(turn: &[Message], cwd: &Path) -> Visuals {
    let mut last_visual = None;
    let mut last_picture = None;
    let mut before: Option<(MediaKey, String)> = None;
    let mut after: Option<(MediaKey, String)> = None;
    let mut cache = RichBlocksCache::default();
    for m in turn.iter().filter(|m| m.role == Role::Assistant) {
        let text = m.content_text.as_str();
        let blocks = cache.blocks(m.id, text);
        for block in blocks {
            match block.view(text) {
                RichBlock::Svg { source, hash } => {
                    last_visual = Some((
                        MediaKey::Svg(hash),
                        "SVG".to_string(),
                        Some(source.to_string()),
                    ));
                }
                RichBlock::Image { alt, dest } => {
                    let key = MediaKey::image(dest, cwd);
                    let title = if alt.is_empty() {
                        dest.to_string()
                    } else {
                        alt.to_string()
                    };
                    last_visual = Some((key.clone(), title.clone(), None));
                    if is_real_picture(&key) {
                        last_picture = Some((key.clone(), title));
                    }
                    if starts_with_ci(alt, "before") {
                        before = Some((key, alt.to_string()));
                    } else if starts_with_ci(alt, "after") {
                        after = Some((key, alt.to_string()));
                    }
                }
                _ => {}
            }
        }
    }
    let before_after = match (before, after) {
        (Some((before, before_title)), Some((after, after_title))) => Some(BeforeAfter {
            before,
            after,
            before_title,
            after_title,
        }),
        _ => None,
    };
    (before_after, last_visual, last_picture)
}

/// Everything one card draw takes from the conversation.
pub struct CardView<'a> {
    /// The finished turn's last message id.
    pub id: Uuid,
    pub data: &'a TurnResultData,
    pub cwd: &'a Path,
    pub workspace_last_edit: Option<LastEdit>,
    pub app_started_at: OffsetDateTime,
    pub files: &'a [FileChange],
    pub source: Source,
    pub reviewers: &'a [(ProviderId, &'static str)],
    pub review: ReviewState<'a>,
    pub owner: ShaderOwner,
    pub mode: CardMode,
    /// The session's checks switch state.
    pub checks_enabled: bool,
    /// Whether this is the current card, whose checker avatar shows the session's checks as off.
    pub current: bool,
    /// Whether the session is busy; a busy current card cannot start a check run.
    pub busy: bool,
    /// Check names triggered from the current card; their rows spin and the Run buttons hide.
    pub running_checks: &'a [String],
    /// The local check currently running on this card's row, if any.
    pub local_check_name: Option<&'a str>,
    /// A "run all checks" is in progress on this card.
    pub run_all: bool,
    /// The current card's local check failure, shown under its expanded rows.
    pub local_check_error: Option<&'a crate::app::local_check::LocalCheckError>,
    /// Whether the session is idle and can send a visible agent prompt now.
    pub can_ask_agent: bool,
    /// The CLI provider and model whose turn ran these checks, shown as the drawer's footer.
    pub triggered_by: Option<(ProviderId, &'a str, OffsetDateTime)>,
    /// Restored printed passes are waiting on the first tree print.
    pub checks_loading: bool,
}

/// What the card asked for.
#[derive(Default)]
pub struct CardOut {
    pub action: Option<ResultCardAction>,
    pub file: Option<usize>,
    pub review: Option<ProviderId>,
}

const PICTURE_MAX_HEIGHT: f32 = 480.0;
/// Smallest ready picture, in points, a card draws; smaller ones stay in their message.
const PICTURE_MIN_WIDTH: f32 = 240.0;
const PICTURE_MIN_HEIGHT: f32 = 120.0;
const PICTURE_CONTROL_INSET: f32 = 12.0;
const PICTURE_CONTROL: f32 = 30.0;
const PICTURE_TOGGLE_HEIGHT: f32 = 28.0;
const CHECK_DOT: f32 = 7.0;
const CHECK_DOT_GAP: f32 = 7.0;
const CHECK_ITEM_GAP: f32 = 14.0;
/// The loading ring that marks the count of running checks.
const CHECK_RING: f32 = 14.0;
const FILES_TOTALS_GAP: f32 = 14.0;
const NARROW_ROW: f32 = 380.0;

/// Right-to-left pixel geometry of the row's right-hand controls.
struct RowLayout {
    arrow: egui::Rect,
    review: Option<egui::Rect>,
    /// The file count, added and removed lines.
    files: [egui::Rect; 3],
    left_edge: f32,
}

fn body_font(ui: &egui::Ui) -> egui::FontId {
    egui::TextStyle::Body.resolve(ui.style())
}

fn text_width(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), theme::text())
        .size()
        .x
}

#[allow(clippy::too_many_arguments)]
fn layout_right(
    ui: &egui::Ui,
    inner: egui::Rect,
    added: usize,
    removed: usize,
    files_visual: Option<&str>,
    review_width: f32,
) -> RowLayout {
    let font = body_font(ui);
    let cy = inner.center().y;
    let icon = |right: f32| {
        egui::Rect::from_min_size(
            egui::pos2(
                right - changes_summary::CARD_ICON,
                cy - changes_summary::CARD_ICON / 2.0,
            ),
            egui::vec2(changes_summary::CARD_ICON, changes_summary::CARD_ICON),
        )
    };
    let arrow = icon(inner.right());
    let mut cursor = arrow.left();
    let review = if review_width > 0.0 {
        cursor -= changes_summary::CARD_GAP;
        let rect = egui::Rect::from_min_max(
            egui::pos2(cursor - review_width, inner.top()),
            egui::pos2(cursor, inner.bottom()),
        );
        cursor = rect.left();
        Some(rect)
    } else {
        None
    };
    let Some(files_visual) = files_visual else {
        let empty = egui::Rect::from_min_max(
            egui::pos2(cursor, inner.top()),
            egui::pos2(cursor, inner.bottom()),
        );
        return RowLayout {
            arrow,
            review,
            files: [empty, empty, empty],
            left_edge: cursor,
        };
    };
    let totals_right = (cursor - changes_summary::CARD_GAP).max(inner.left());
    let removed_text = format!("\u{2212}{removed}");
    let removed_width = text_width(ui, &removed_text, &font);
    let removed_rect = egui::Rect::from_min_max(
        egui::pos2(
            (totals_right - removed_width).max(inner.left()),
            inner.top(),
        ),
        egui::pos2(totals_right, inner.bottom()),
    );
    let added_text = format!("+{added}");
    let added_width = text_width(ui, &added_text, &font);
    let added_right = (removed_rect.left() - changes_summary::CARD_COUNT_GAP).max(inner.left());
    let added_rect = egui::Rect::from_min_max(
        egui::pos2((added_right - added_width).max(inner.left()), inner.top()),
        egui::pos2(added_right, inner.bottom()),
    );
    let width = text_width(ui, files_visual, &font);
    let right = (added_rect.left() - FILES_TOTALS_GAP).max(inner.left());
    let files_rect = egui::Rect::from_min_max(
        egui::pos2((right - width).max(inner.left()), inner.top()),
        egui::pos2(right, inner.bottom()),
    );
    RowLayout {
        arrow,
        review,
        files: [files_rect, added_rect, removed_rect],
        left_edge: files_rect.left(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ClosedState {
    // In the order of the closed row.
    Failed,
    Running,
    Passed,
    OutOfDate,
    NotConfirmed,
    Stopped,
    NotRun,
}

fn closed_state(status: CheckStatus) -> ClosedState {
    match status {
        CheckStatus::Failed => ClosedState::Failed,
        CheckStatus::Passed => ClosedState::Passed,
        CheckStatus::OutOfDate => ClosedState::OutOfDate,
        CheckStatus::NotRun => ClosedState::NotRun,
        CheckStatus::Running => ClosedState::Running,
        CheckStatus::Stopped => ClosedState::Stopped,
        CheckStatus::NotConfirmed | CheckStatus::PassedReported | CheckStatus::Ran => {
            ClosedState::NotConfirmed
        }
    }
}

fn closed_state_status(state: ClosedState) -> CheckStatus {
    match state {
        ClosedState::Failed => CheckStatus::Failed,
        ClosedState::OutOfDate => CheckStatus::OutOfDate,
        ClosedState::NotConfirmed => CheckStatus::NotConfirmed,
        ClosedState::NotRun => CheckStatus::NotRun,
        ClosedState::Passed => CheckStatus::Passed,
        ClosedState::Running => CheckStatus::Running,
        ClosedState::Stopped => CheckStatus::Stopped,
    }
}

/// The checks in one state on the closed row: its mark and how many. The tooltip names them.
struct ClosedItem {
    status: CheckStatus,
    loading: bool,
    label: String,
    tooltip: String,
}

fn closed_items(
    rows: &[CheckRow],
    statuses: &[CheckStatus],
    checks_loading: bool,
    app_started_at: OffsetDateTime,
    cwd: Option<&Path>,
) -> Vec<ClosedItem> {
    let t = &crate::i18n::t().chat;
    let mut groups = std::collections::BTreeMap::<ClosedState, Vec<&CheckRow>>::new();
    let mut loading_rows: Vec<&CheckRow> = Vec::new();
    for (row, status) in rows.iter().zip(statuses) {
        if checks::check_loading(row, checks_loading, app_started_at) {
            loading_rows.push(row);
            continue;
        }
        let state = if row.wrong_checkout.is_some()
            && matches!(status, CheckStatus::Passed | CheckStatus::PassedReported)
        {
            ClosedState::OutOfDate
        } else {
            closed_state(*status)
        };
        groups.entry(state).or_default().push(row);
    }
    let mut items: Vec<ClosedItem> = groups
        .into_iter()
        .map(|(state, group)| {
            let word = match state {
                ClosedState::Failed => t.checks_count_failed,
                ClosedState::Running => t.checks_count_running,
                ClosedState::Passed => t.checks_count_passed,
                ClosedState::OutOfDate => t.checks_count_out_of_date,
                ClosedState::NotConfirmed => t.checks_count_not_confirmed,
                ClosedState::Stopped => t.checks_count_stopped,
                ClosedState::NotRun => t.checks_count_not_run,
            };
            let mut lines = Vec::new();
            for row in &group {
                lines.push(match checks::duration_tooltip(row) {
                    Some(duration) => format!("{}\n{duration}", row.name),
                    None => row.name.clone(),
                });
                lines.extend(checks::row_tips(row, cwd));
            }
            ClosedItem {
                status: closed_state_status(state),
                loading: false,
                label: word(group.len()),
                tooltip: lines.join("\n"),
            }
        })
        .collect();
    if !loading_rows.is_empty() {
        let mut lines = Vec::new();
        for row in &loading_rows {
            lines.push(match checks::duration_tooltip(row) {
                Some(duration) => format!("{}\n{duration}", row.name),
                None => row.name.clone(),
            });
            lines.extend(checks::row_tips(row, cwd));
        }
        items.push(ClosedItem {
            status: CheckStatus::NotRun,
            loading: true,
            label: t.checks_loading.to_string(),
            tooltip: lines.join("\n"),
        });
    }
    items
}

fn closed_rows_folder_tip(rows: &[CheckRow], cwd: Option<&Path>) -> Option<String> {
    rows.iter()
        .find_map(|row| checks::wrong_checkout_tip(row, cwd))
        .or_else(|| rows.iter().find_map(|row| checks::foreign_tip(row, cwd)))
}

/// A count's width: its mark, or the loading ring while running, and its text.
fn closed_item_width(ui: &egui::Ui, item: &ClosedItem) -> f32 {
    let mark = if item.loading || item.status == CheckStatus::Running {
        CHECK_RING
    } else {
        CHECK_DOT
    };
    mark + CHECK_DOT_GAP + text_width(ui, &item.label, &body_font(ui))
}

/// The counts side by side.
fn closed_items_width(ui: &egui::Ui, items: &[ClosedItem]) -> f32 {
    items
        .iter()
        .map(|item| closed_item_width(ui, item))
        .sum::<f32>()
        + CHECK_ITEM_GAP * items.len().saturating_sub(1) as f32
}

/// A closed-row mark: its color, and whether it is a ring instead of a dot.
struct CheckLook {
    dot: egui::Color32,
    hollow: bool,
}

fn check_look(status: CheckStatus) -> CheckLook {
    let dot = match status {
        CheckStatus::Failed => theme::indicator_danger(),
        CheckStatus::Passed => theme::indicator_ok(),
        CheckStatus::OutOfDate => theme::indicator_warn(),
        CheckStatus::PassedReported
        | CheckStatus::NotConfirmed
        | CheckStatus::Ran
        | CheckStatus::NotRun
        | CheckStatus::Running
        | CheckStatus::Stopped => theme::indicator_idle(),
    };
    CheckLook {
        dot,
        hollow: status == CheckStatus::NotRun,
    }
}

/// The dot (or ring) at the left of `rect`, `CHECK_DOT` wide either way. Not clipped to `rect`:
/// the smoothed edge reaches just past it. Snapped to whole pixels, so every mark looks the same.
fn paint_check_mark(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32, hollow: bool) {
    use egui::emath::GuiRounding as _;
    const RING: f32 = 1.5;
    let radius = CHECK_DOT / 2.0;
    let center =
        egui::pos2(rect.left() + radius, rect.center().y).round_to_pixels(ui.pixels_per_point());
    if hollow {
        // egui strokes a circle outside its radius.
        ui.painter()
            .circle_stroke(center, radius - RING, egui::Stroke::new(RING, color));
    } else {
        ui.painter().circle_filled(center, radius, color);
    }
}

fn paint_closed_item(ui: &mut egui::Ui, rect: egui::Rect, id: egui::Id, item: &ClosedItem) {
    let look = check_look(item.status);
    let label = item.label.clone();
    let response = ui.interact(rect, id, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
    response.on_hover_text(item.tooltip.clone());

    let mark = if item.loading {
        let box_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.center().y - CHECK_RING / 2.0),
            egui::Vec2::splat(CHECK_RING),
        );
        crate::ui::paint_spinner(
            ui.painter(),
            egui::Rect::from_center_size(box_rect.center(), egui::Vec2::splat(12.0)),
        );
        CHECK_RING
    } else if item.status == CheckStatus::Running {
        let ring = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.center().y - CHECK_RING / 2.0),
            egui::Vec2::splat(CHECK_RING),
        );
        crate::ui::paint_ring(ui.painter(), ring);
        CHECK_RING
    } else {
        paint_check_mark(ui, rect, look.dot, look.hollow);
        CHECK_DOT
    };
    let color = if item.loading {
        theme::text_muted()
    } else {
        theme::text()
    };
    let painter = ui.painter().with_clip_rect(rect);
    let galley = painter.layout_no_wrap(label, body_font(ui), color);
    let pos = egui::pos2(
        rect.left() + mark + CHECK_DOT_GAP,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(pos, galley, color);
}

/// The closed row's counts, each in full, scrolling sideways in `rect` when they do not fit. A
/// plain wheel still scrolls the chat. Returns where the scroll bar is, if there is one.
const FOLDER_MARK: f32 = 14.0;

fn show_closed_items(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    card: Uuid,
    items: &[ClosedItem],
    folder_tip: Option<&str>,
) -> Option<egui::Rect> {
    const BAR: f32 = 6.0;
    // A pixel each side, for the smoothed edge of the first mark.
    let area = rect.expand2(egui::vec2(1.0, 0.0));
    let folder_space = if folder_tip.is_some() {
        FOLDER_MARK + CHECK_ITEM_GAP
    } else {
        0.0
    };
    let width = closed_items_width(ui, items) + folder_space + 2.0;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
    child.spacing_mut().scroll = egui::style::ScrollStyle {
        bar_width: BAR,
        floating_allocated_width: 0.0,
        bar_outer_margin: 0.0,
        foreground_color: false,
        ..egui::style::ScrollStyle::thin()
    };
    egui::ScrollArea::horizontal()
        .id_salt(("result_checks_scroll", card))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            let (content, _) =
                ui.allocate_exact_size(egui::vec2(width, area.height()), egui::Sense::hover());
            let mut x = content.left() + 1.0;
            if let Some(tip) = folder_tip {
                let folder_rect = egui::Rect::from_min_size(
                    egui::pos2(x, content.center().y - FOLDER_MARK / 2.0),
                    egui::vec2(FOLDER_MARK, FOLDER_MARK),
                );
                controls::paint_centered_glyph(
                    ui,
                    folder_rect,
                    icons::FOLDER,
                    FOLDER_MARK,
                    theme::indicator_warn(),
                );
                ui.interact(
                    folder_rect,
                    egui::Id::unique(("result_check_folder", card)),
                    egui::Sense::hover(),
                )
                .on_hover_text(tip);
                x += folder_space;
            }
            for (i, item) in items.iter().enumerate() {
                let width = closed_item_width(ui, item);
                let rect = egui::Rect::from_min_size(
                    egui::pos2(x, content.center().y - 10.0),
                    egui::vec2(width, 20.0),
                );
                let id = egui::Id::unique(("result_check", card, i));
                paint_closed_item(ui, rect, id, item);
                x += width + CHECK_ITEM_GAP;
            }
        });
    (width > area.width())
        .then(|| egui::Rect::from_min_max(egui::pos2(area.left(), area.bottom() - BAR), area.max))
}

fn paint_text_cell(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    visual: &str,
    accessible: &str,
    color: egui::Color32,
    align_right: bool,
) {
    let response = ui.interact(rect, id, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, accessible));
    let painter = ui.painter().with_clip_rect(rect);
    let galley = painter.layout_no_wrap(visual.to_owned(), body_font(ui), color);
    let x = if align_right {
        rect.right() - galley.size().x
    } else {
        rect.left()
    };
    painter.galley(
        egui::pos2(x, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
}

fn checks_off_item(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    off_text: &str,
    tip: &str,
    enabled: bool,
) -> bool {
    let response = ui.interact(
        rect,
        id,
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, off_text));
    } else {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, off_text));
    }
    paint_check_mark(ui, rect, theme::text_muted(), true);
    let painter = ui.painter().with_clip_rect(rect);
    let galley = painter.layout_no_wrap(off_text.to_owned(), body_font(ui), theme::text_muted());
    painter.galley(
        egui::pos2(
            rect.left() + CHECK_DOT + CHECK_DOT_GAP,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        theme::text_muted(),
    );
    let keyboard = enabled
        && response.has_focus()
        && ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    let clicked = enabled && (response.clicked() || keyboard);
    if clicked {
        response.request_focus();
    }
    if enabled {
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip);
        let _ = response;
    }
    clicked
}

#[derive(Clone)]
struct PictureSpec {
    key: MediaKey,
    title: String,
    source: Option<String>,
    /// Both sides when the picture is a Before/After pair; `key` is the selected side.
    before_after: Option<(MediaKey, MediaKey)>,
}

#[derive(Default)]
struct PictureOut {
    zoom: Option<PictureSpec>,
    point: Option<PictureSpec>,
    open_window: Option<PictureSpec>,
    save: Option<PictureSpec>,
    toggle_choice: Option<usize>,
}

fn fit_inside(size: egui::Vec2, max_width: f32, max_height: f32) -> egui::Vec2 {
    let size = size.max(egui::vec2(1.0, 1.0));
    let max_width = max_width.max(1.0);
    let max_height = max_height.max(1.0);
    let scale = (max_width / size.x).min(max_height / size.y).min(1.0);
    (size * scale).max(egui::vec2(1.0, 1.0))
}

/// Fits `size` inside `width` with a height cap of `PICTURE_MAX_HEIGHT`, preserving proportions.
fn fit_picture(size: egui::Vec2, width: f32) -> egui::Vec2 {
    fit_inside(size, width, PICTURE_MAX_HEIGHT)
}

/// The ready size of a picture spec when it is big enough for a card.
fn card_ready_size(media: &MediaCache, spec: &PictureSpec) -> Option<egui::Vec2> {
    ready_key_size(media, &spec.key).filter(|size| fits_card(*size))
}

/// Round only the corners where the picture itself touches the card's outer corners.
fn picture_corners(image: egui::Rect, area: egui::Rect, has_row: bool) -> egui::CornerRadius {
    let touches = |a: f32, b: f32| (a - b).abs() < 0.5;
    let left = touches(image.left(), area.left());
    let right = touches(image.right(), area.right());
    let top = touches(image.top(), area.top());
    let bottom = !has_row && touches(image.bottom(), area.bottom());
    egui::CornerRadius {
        nw: if left && top { theme::CARD_RADIUS } else { 0 },
        ne: if right && top { theme::CARD_RADIUS } else { 0 },
        sw: if left && bottom {
            theme::CARD_RADIUS
        } else {
            0
        },
        se: if right && bottom {
            theme::CARD_RADIUS
        } else {
            0
        },
    }
}

fn overlay_icon_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    label: &str,
) -> egui::Response {
    let response = ui.interact(rect, id, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

/// The save button at the top right of a picture that has no other controls there. It shows
/// while the pointer is over the picture or it has the focus. True when clicked.
pub(crate) fn save_picture_button(ui: &mut egui::Ui, image: egui::Rect, id: egui::Id) -> bool {
    let size = egui::Vec2::splat(PICTURE_CONTROL);
    // Closer to the edge on a thumbnail, and never outside a tiny picture's own corner.
    let inset = (PICTURE_CONTROL_INSET / 2.0).min((image.height() - size.y).max(0.0) / 2.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(image.right() - inset - size.x, image.top() + inset),
        size,
    );
    let button = overlay_icon_button(ui, rect, id, crate::i18n::t().chat.rich_save_image);
    let hovered = ui.rect_contains_pointer(image.union(rect));
    if hovered || button.has_focus() {
        let radius = egui::CornerRadius::same(theme::BUTTON_RADIUS);
        ui.painter()
            .rect_filled(rect, radius, theme::overlay_fill());
        if button.has_focus() {
            ui.painter().rect_stroke(
                rect.shrink(2.0),
                egui::CornerRadius::same(theme::BUTTON_RADIUS.saturating_sub(2)),
                egui::Stroke::new(1.5, theme::overlay_text()),
                egui::StrokeKind::Inside,
            );
        }
        let size = egui::TextStyle::Button.resolve(ui.style()).size;
        controls::paint_centered_glyph(ui, rect, icons::DOWNLOAD, size, theme::overlay_text());
    }
    overlay_activated(ui, &button)
}

fn overlay_activated(ui: &mut egui::Ui, response: &egui::Response) -> bool {
    let keyboard = response.has_focus()
        && ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    let clicked = response.clicked() || keyboard;
    if clicked {
        response.request_focus();
    }
    clicked
}

#[allow(clippy::too_many_arguments)]
fn picture_controls(
    ui: &mut egui::Ui,
    img_rect: egui::Rect,
    id: Uuid,
    spec: &PictureSpec,
    pair: Option<(&str, &str, bool)>,
    out: &mut PictureOut,
) -> Vec<egui::Rect> {
    let t = &crate::i18n::t().chat;
    let size = egui::vec2(PICTURE_CONTROL, PICTURE_CONTROL);
    let group_w = size.x * 4.0;
    let group_rect = egui::Rect::from_min_size(
        egui::pos2(
            img_rect.right() - PICTURE_CONTROL_INSET - group_w,
            img_rect.top() + PICTURE_CONTROL_INSET,
        ),
        egui::vec2(group_w, size.y),
    );
    let zoom_rect = egui::Rect::from_min_size(group_rect.min, size);
    let point_rect = egui::Rect::from_min_size(group_rect.min + egui::vec2(size.x, 0.0), size);
    let open_rect = egui::Rect::from_min_size(group_rect.min + egui::vec2(size.x * 2.0, 0.0), size);
    let save_rect = egui::Rect::from_min_size(group_rect.min + egui::vec2(size.x * 3.0, 0.0), size);
    let zoom = overlay_icon_button(
        ui,
        zoom_rect,
        egui::Id::unique(("result_picture_zoom", id)),
        t.rich_zoom,
    );
    let point = overlay_icon_button(
        ui,
        point_rect,
        egui::Id::unique(("result_picture_point", id)),
        t.point_and_fix,
    );
    let open = overlay_icon_button(
        ui,
        open_rect,
        egui::Id::unique(("result_picture_open", id)),
        t.rich_canvas_open_window,
    );
    let save = overlay_icon_button(
        ui,
        save_rect,
        egui::Id::unique(("result_picture_save", id)),
        t.rich_save_image,
    );

    let mut toggle_info = None;
    if let Some((before, after, selected_before)) = pair {
        let font = body_font(ui);
        let pad_x = 10.0;
        let gap = 2.0;
        let outer = 2.0;
        let labels = [before, after];
        let widths: Vec<f32> = labels
            .iter()
            .map(|label| text_width(ui, label, &font) + 2.0 * pad_x)
            .collect();
        let total_w = widths[0] + widths[1] + gap + 2.0 * outer;
        let group = egui::Rect::from_min_size(
            egui::pos2(
                img_rect.center().x - total_w / 2.0,
                img_rect.bottom() - PICTURE_CONTROL_INSET - PICTURE_TOGGLE_HEIGHT,
            ),
            egui::vec2(total_w, PICTURE_TOGGLE_HEIGHT),
        );
        let seg_h = PICTURE_TOGGLE_HEIGHT - 2.0 * outer;
        let before_rect = egui::Rect::from_min_size(
            egui::pos2(group.left() + outer, group.top() + outer),
            egui::vec2(widths[0], seg_h),
        );
        let after_rect = egui::Rect::from_min_size(
            egui::pos2(before_rect.right() + gap, group.top() + outer),
            egui::vec2(widths[1], seg_h),
        );
        let before_resp = ui.interact(
            before_rect,
            egui::Id::unique(("result_before", id)),
            egui::Sense::click(),
        );
        let after_resp = ui.interact(
            after_rect,
            egui::Id::unique(("result_after", id)),
            egui::Sense::click(),
        );
        before_resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, selected_before, before)
        });
        after_resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, !selected_before, after)
        });
        let before_click = overlay_activated(ui, &before_resp);
        let after_click = overlay_activated(ui, &after_resp);
        let before_focused = before_resp.has_focus();
        let after_focused = after_resp.has_focus();
        let _ = before_resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(before);
        let _ = after_resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(after);
        if before_click {
            out.toggle_choice = Some(0);
        } else if after_click {
            out.toggle_choice = Some(1);
        }
        toggle_info = Some((
            group,
            before_rect,
            after_rect,
            selected_before,
            before_focused,
            after_focused,
        ));
    }

    let pointer_inside = ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|pos| img_rect.contains(pos));
    let focused = zoom.has_focus() || point.has_focus() || open.has_focus() || save.has_focus();
    let visible = pointer_inside || focused;

    let mut controls_rects = vec![group_rect];
    if let Some((group, before_rect, after_rect, selected_before, before_focused, after_focused)) =
        toggle_info
    {
        let painter = ui.painter();
        painter.rect_filled(
            group,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            theme::overlay_fill(),
        );
        let selected_rect = if selected_before {
            before_rect
        } else {
            after_rect
        };
        painter.rect_filled(
            selected_rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS.saturating_sub(1)),
            theme::overlay_selected_fill(),
        );
        let font = body_font(ui);
        for (rect, label, focused) in [
            (before_rect, pair.map_or("", |p| p.0), before_focused),
            (after_rect, pair.map_or("", |p| p.1), after_focused),
        ] {
            let color = theme::overlay_text();
            let galley = painter.layout_no_wrap(label.to_owned(), font.clone(), color);
            painter.galley(
                egui::pos2(
                    rect.center().x - galley.size().x / 2.0,
                    rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                color,
            );
            if focused {
                painter.rect_stroke(
                    rect.shrink(2.0),
                    egui::CornerRadius::same(theme::BUTTON_RADIUS.saturating_sub(2)),
                    egui::Stroke::new(1.5, theme::overlay_text()),
                    egui::StrokeKind::Inside,
                );
            }
        }
        controls_rects.push(before_rect);
        controls_rects.push(after_rect);
    }

    if visible {
        let painter = ui.painter();
        painter.rect_filled(
            group_rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            theme::overlay_fill(),
        );
        let font = egui::TextStyle::Button.resolve(ui.style());
        for (rect, glyph, focused) in [
            (zoom_rect, icons::ZOOM, zoom.has_focus()),
            (point_rect, icons::COMPUTER, point.has_focus()),
            (open_rect, icons::EXTERNAL_LINK, open.has_focus()),
            (save_rect, icons::DOWNLOAD, save.has_focus()),
        ] {
            if focused {
                painter.rect_stroke(
                    rect.shrink(2.0),
                    egui::CornerRadius::same(theme::BUTTON_RADIUS.saturating_sub(2)),
                    egui::Stroke::new(1.5, theme::overlay_text()),
                    egui::StrokeKind::Inside,
                );
            }
            controls::paint_centered_glyph(ui, rect, glyph, font.size, theme::overlay_text());
        }
    }

    if overlay_activated(ui, &zoom) {
        out.zoom = Some(spec.clone());
    }
    if overlay_activated(ui, &point) {
        out.point = Some(spec.clone());
    }
    if overlay_activated(ui, &open) {
        out.open_window = Some(spec.clone());
    }
    if overlay_activated(ui, &save) {
        out.save = Some(spec.clone());
    }
    controls_rects
}

#[allow(clippy::too_many_arguments)]
fn show_picture_content(
    ui: &mut egui::Ui,
    media: &MediaCache,
    spec: &PictureSpec,
    id: Uuid,
    card_width: f32,
    area_height: f32,
    has_row: bool,
    pair: Option<(&str, &str, bool)>,
    out: &mut PictureOut,
) {
    media.show(ui.ctx(), &spec.key, false, spec.source.as_deref());
    let Some(MediaState::Ready { texture, size, .. }) = media.state(&spec.key, false) else {
        return;
    };
    let (area, _) = ui.allocate_exact_size(
        egui::vec2(card_width.max(1.0), area_height.max(1.0)),
        egui::Sense::hover(),
    );
    let size = size.max(egui::vec2(1.0, 1.0));
    let fitted = fit_inside(size, area.width(), area.height());
    let img_rect = egui::Rect::from_center_size(area.center(), fitted);
    let corners = picture_corners(img_rect, area, has_row);
    ui.painter()
        .rect_filled(img_rect, corners, theme::media_bg());
    let response = {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(img_rect).layout(
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
        ));
        child.add(
            egui::Image::new((texture.id(), fitted))
                .fit_to_exact_size(fitted)
                .alt_text(spec.title.clone())
                .corner_radius(corners)
                .sense(egui::Sense::click()),
        )
    };
    let response = response.on_hover_cursor(egui::CursorIcon::ZoomIn);
    let controls = picture_controls(ui, area, id, spec, pair, out);
    let pointer = ui.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
    let over_controls = pointer.is_some_and(|pos| controls.iter().any(|rect| rect.contains(pos)));
    if response.clicked() && !over_controls {
        out.zoom = Some(spec.clone());
    }
}

#[derive(Default)]
struct ContentOut {
    action: Option<ResultCardAction>,
    card: changes_summary::CardOut,
}

fn shown_statuses(view: &CardView<'_>) -> Vec<CheckStatus> {
    view.data
        .checks
        .iter()
        .map(|row| row.shown_status(view.workspace_last_edit, view.app_started_at))
        .collect()
}

/// Lines added and removed across the files.
fn line_totals(files: &[FileChange]) -> (usize, usize) {
    files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed))
}

/// The card width that shows every count of the closed row in full beside its right side.
fn closed_row_width(ui: &egui::Ui, view: &CardView<'_>) -> f32 {
    if !view.mode.has_checks() || view.data.checks.is_empty() {
        return 0.0;
    }
    let statuses = shown_statuses(view);
    let (added, removed) = line_totals(view.files);
    // The right side, measured against a row with room to spare.
    let wide = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(10_000.0, changes_summary::CARD_ROW_HEIGHT),
    );
    let files_label =
        (!view.files.is_empty()).then(|| (crate::i18n::t().chat.result_files)(view.files.len()));
    let right = layout_right(
        ui,
        wide,
        added,
        removed,
        files_label.as_deref(),
        changes_summary::review_icon_width(ui, view.review, view.reviewers),
    );
    let items = closed_items(
        &view.data.checks,
        &statuses,
        view.checks_loading,
        view.app_started_at,
        Some(view.cwd),
    );
    let folder_width = if closed_rows_folder_tip(&view.data.checks, Some(view.cwd)).is_some() {
        FOLDER_MARK + CHECK_ITEM_GAP
    } else {
        0.0
    };
    let shell_info_width = if view.data.shell_proxy_inactive.is_some() {
        SHELL_INFO_ICON + SHELL_INFO_GAP
    } else {
        0.0
    };
    (closed_items_width(ui, &items)
        + folder_width
        + shell_info_width
        + changes_summary::CARD_GAP
        + (wide.right() - right.left_edge)
        + 2.0 * changes_summary::CARD_ROW_PAD)
        .ceil()
}

fn show_full_content(ui: &mut egui::Ui, view: &CardView<'_>, open: &mut bool) -> ContentOut {
    let t = &crate::i18n::t().chat;
    let mut out = ContentOut::default();
    let statuses = shown_statuses(view);
    let off = view.data.checks_off || !view.checks_enabled;
    let checks_off_enabled = view.current && !view.busy;
    let review_width = changes_summary::review_icon_width(ui, view.review, view.reviewers);
    let (added, removed) = line_totals(view.files);
    let files_count = view.files.len();
    let has_files = files_count > 0;
    let full_files = (t.result_files)(files_count);
    let number_only = files_count.to_string();
    let row_width = ui.available_width().max(1.0);
    let (row_rect, row_resp) = ui.allocate_exact_size(
        egui::vec2(row_width, changes_summary::CARD_ROW_HEIGHT),
        egui::Sense::hover(),
    );
    let vessel_height = card_vessel_height(view.data, view.mode);
    let vessel = (vessel_height > 0.0).then(|| {
        let (area, resp) =
            ui.allocate_exact_size(egui::vec2(row_width, vessel_height), egui::Sense::hover());
        let slot = egui::Rect::from_min_size(
            egui::pos2(area.left() + changes_summary::CARD_ROW_PAD, area.top()),
            egui::vec2(
                (area.width() - 2.0 * changes_summary::CARD_ROW_PAD).max(1.0),
                vessel::space(),
            ),
        );
        (area, slot, resp)
    });
    let vessel_bottom = vessel
        .as_ref()
        .map_or(row_rect.bottom(), |(area, _, _)| area.bottom());
    let inner = egui::Rect::from_min_max(
        egui::pos2(
            row_rect.left() + changes_summary::CARD_ROW_PAD,
            row_rect.top(),
        ),
        egui::pos2(
            row_rect.right() - changes_summary::CARD_ROW_PAD,
            row_rect.bottom(),
        ),
    );
    let mut files_visual = if row_width < NARROW_ROW {
        number_only.clone()
    } else {
        full_files.clone()
    };
    let mut layout = layout_right(
        ui,
        inner,
        added,
        removed,
        has_files.then_some(files_visual.as_str()),
        review_width,
    );
    if has_files
        && files_visual == full_files
        && layout.left_edge - changes_summary::CARD_GAP < inner.left() + 24.0
    {
        files_visual = number_only;
        layout = layout_right(
            ui,
            inner,
            added,
            removed,
            Some(files_visual.as_str()),
            review_width,
        );
    }

    let left_rect = egui::Rect::from_min_max(
        inner.min,
        egui::pos2(
            (layout.left_edge - changes_summary::CARD_GAP).max(inner.left()),
            inner.bottom(),
        ),
    );
    let mut checks_off_rect = None;
    let mut scroll_bar_rect = None;
    let mut run_all_rect = None;
    let mut shell_info_rect = None;
    if view.data.checks.is_empty() {
        if off {
            let width = CHECK_DOT + CHECK_DOT_GAP + text_width(ui, t.checks_off, &body_font(ui));
            let rect = egui::Rect::from_min_size(
                egui::pos2(left_rect.left(), row_rect.center().y - 12.0),
                egui::vec2(width.min(left_rect.width()), 24.0),
            );
            if checks_off_enabled {
                checks_off_rect = Some(rect);
            }
            if checks_off_item(
                ui,
                rect,
                egui::Id::unique(("result_checks_off", view.id)),
                t.checks_off,
                t.checks_run_once_tip,
                checks_off_enabled,
            ) {
                out.action = Some(ResultCardAction::RunChecks);
            }
        } else {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(left_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            child.shrink_clip_rect(left_rect);
            child.add(
                egui::Label::new(RichText::new(t.checks_none).color(theme::text_muted()))
                    .truncate()
                    .selectable(false),
            );
        }
    } else {
        let items = closed_items(
            &view.data.checks,
            &statuses,
            view.checks_loading,
            view.app_started_at,
            Some(view.cwd),
        );
        let folder_tip = closed_rows_folder_tip(&view.data.checks, Some(view.cwd));
        // The button follows the counts: a spinner while running all, else Play if a row has one.
        let requests = if view.run_all
            || !view.current
            || view.busy
            || !view.running_checks.is_empty()
            || view.local_check_name.is_some()
        {
            Vec::new()
        } else {
            checks::run_all_requests(
                &view.data.checks,
                view.workspace_last_edit,
                view.app_started_at,
                view.checks_loading,
            )
        };
        let running_all = view.current && view.run_all;
        let button = running_all || !requests.is_empty();
        let mut items_rect = left_rect;
        if let Some(reason) = view.data.shell_proxy_inactive {
            let rect = egui::Rect::from_min_size(
                egui::pos2(
                    left_rect.left(),
                    row_rect.center().y - SHELL_INFO_ICON / 2.0,
                ),
                egui::Vec2::splat(SHELL_INFO_ICON),
            );
            paint_shell_proxy_info(
                ui,
                rect,
                egui::Id::unique(("result_shell_info", view.id)),
                reason,
            );
            shell_info_rect = Some(rect);
            let shift = (SHELL_INFO_ICON + SHELL_INFO_GAP).min(items_rect.width());
            items_rect.min.x += shift;
        }
        if button {
            let room = items_rect.max.x - checks::RUN_BUTTON_SIZE - changes_summary::CARD_GAP;
            items_rect.max.x = room.max(items_rect.min.x);
        }
        scroll_bar_rect = show_closed_items(ui, items_rect, view.id, &items, folder_tip.as_deref());
        if button {
            let folder = folder_tip
                .as_ref()
                .map_or(0.0, |_| FOLDER_MARK + CHECK_ITEM_GAP);
            let end = items_rect.left() + folder + closed_items_width(ui, &items);
            let left = end.min(items_rect.right()) + changes_summary::CARD_GAP;
            let rect = egui::Rect::from_min_size(
                egui::pos2(left, row_rect.center().y - checks::RUN_BUTTON_SIZE / 2.0),
                egui::Vec2::splat(checks::RUN_BUTTON_SIZE),
            );
            run_all_rect = Some(rect);
            let id = egui::Id::unique(("result_run_all", view.id));
            if checks::run_all_button(ui, rect, id, running_all) {
                out.action = Some(if running_all {
                    ResultCardAction::CancelLocalCheck
                } else {
                    ResultCardAction::RunAll(requests)
                });
            }
        }
    }

    if has_files {
        let [files_rect, added_rect, removed_rect] = layout.files;
        paint_text_cell(
            ui,
            files_rect,
            egui::Id::unique(("result_files", view.id)),
            &files_visual,
            &full_files,
            theme::text(),
            true,
        );
        paint_text_cell(
            ui,
            added_rect,
            egui::Id::unique(("result_added", view.id)),
            &format!("+{added}"),
            &format!("+{added}"),
            changes_summary::added_color(added),
            true,
        );
        paint_text_cell(
            ui,
            removed_rect,
            egui::Id::unique(("result_removed", view.id)),
            &format!("\u{2212}{removed}"),
            &format!("\u{2212}{removed}"),
            changes_summary::removed_color(removed),
            true,
        );
    }
    if let Some(review_rect) = layout.review {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(review_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        child.spacing_mut().item_spacing.x = 4.0;
        let control = changes_summary::review_icons(&mut child, view.review, view.reviewers);
        out.card.review = control.review;
        out.card.scroll_to = control.scroll_to;
    }
    let glyph = if *open {
        icons::EXPANDED
    } else {
        icons::COLLAPSED
    };
    let label = if *open {
        t.result_hide_checks_files
    } else {
        t.result_show_checks_files
    };
    let arrow_clicked = controls::card_icon_button(
        ui,
        layout.arrow,
        egui::Id::unique(("result_arrow", view.id)),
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
        checks_off_rect.is_some_and(|r| r.contains(pos))
            || shell_info_rect.is_some_and(|r| r.contains(pos))
            || layout.review.is_some_and(|r| r.contains(pos))
            || layout.arrow.contains(pos)
            || run_all_rect.is_some_and(|r| r.contains(pos))
            || scroll_bar_rect.is_some_and(|r| r.contains(pos))
    });
    let hit_hovered = row_resp.contains_pointer()
        || vessel
            .as_ref()
            .is_some_and(|(_, _, resp)| resp.contains_pointer());
    if hit_hovered && !over_other {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let row_clicked = hit_hovered && primary_clicked && !over_other;
    if arrow_clicked || row_clicked {
        *open = !*open;
        changes_summary::set_expanded(ui.ctx(), view.id, *open);
    }
    if let Some((area, slot, _)) = vessel {
        let targets = card_vessel_state(
            &view.data.checks,
            view.workspace_last_edit,
            view.app_started_at,
            view.checks_loading,
            view.running_checks,
        );
        let motion = vessel::motion(
            ui,
            egui::Id::unique(("result_vessel", view.id)),
            row_rect.union(area),
            targets,
        );
        vessel::paint(ui, slot, motion);
    }
    let progress = changes_summary::expand_progress(ui, view.id, *open);
    if progress > 0.0 {
        ui.painter().hline(
            row_rect.x_range(),
            vessel_bottom,
            egui::Stroke::new(1.0, divider_color().linear_multiply(progress)),
        );
    }

    let rows = &view.data.checks;
    let has_checks = !rows.is_empty() || view.data.checks_cut > 0;
    let has_files = !view.files.is_empty();
    let local_check_error = view.local_check_error.filter(|_| view.current);
    let can_ask_agent = view.current && view.can_ask_agent;
    let has_error = local_check_error.is_some();
    let triggered_by = view.triggered_by.filter(|_| view.mode.has_checks());
    let last_updated = view
        .mode
        .has_checks()
        .then(|| view.data.last_updated())
        .flatten();
    let folders = view
        .mode
        .has_checks()
        .then(|| footer_folders(&view.data.checks))
        .flatten();
    let shell_info = view
        .data
        .shell_proxy_inactive
        .filter(|_| view.mode.has_checks() && !view.data.checks.is_empty());
    let has_footer = folders.is_some() || triggered_by.is_some() || last_updated.is_some();
    if progress > 0.0 && (has_checks || has_files || has_error || has_footer) {
        let show_all = changes_summary::shows_all(ui.ctx(), view.id);
        let content_width = (ui.available_width() - 2.0 * changes_summary::CARD_ROW_PAD).max(1.0);
        let can_fix_failed = can_ask_agent
            && view.mode == CardMode::Full
            && rows.iter().any(|row| row.status == CheckStatus::Failed);
        let error_followed_by_row = local_check_error.is_some_and(|error| {
            rows.iter()
                .position(|row| row.name == error.name)
                .is_some_and(|index| index + 1 < rows.len())
        });
        let error_height = local_check_error.map_or(0.0, |error| {
            checks::local_check_error_block_height(
                ui.ctx(),
                error,
                can_ask_agent && view.mode == CardMode::Full,
                can_fix_failed,
                error_followed_by_row,
                content_width,
            )
        });
        let fallback_h = drawer_height(
            view.data,
            view.files.len(),
            show_all,
            view.mode,
            can_ask_agent,
            error_height,
            triggered_by.is_some(),
        );
        changes_summary::show_drawer(ui, view.id, progress, fallback_h, |ui| {
            if has_checks || has_error {
                match checks::show_expanded_rows(
                    ui,
                    rows,
                    view.data.checks_cut,
                    view.workspace_last_edit,
                    view.app_started_at,
                    Some(view.cwd),
                    view.current,
                    view.busy,
                    can_ask_agent,
                    local_check_error,
                    view.checks_loading,
                    view.running_checks,
                    view.local_check_name,
                    view.current && view.run_all,
                    egui::Id::unique(("result_checks", view.id)),
                ) {
                    Some(checks::ExpandedClick::FixFailed) => {
                        let failed: Vec<&CheckRow> = rows
                            .iter()
                            .filter(|row| {
                                row.shown_status(view.workspace_last_edit, view.app_started_at)
                                    == CheckStatus::Failed
                            })
                            .collect();
                        out.action = Some(ResultCardAction::FixFailed {
                            prompt: checks::fix_failed_prompt(&failed),
                        });
                    }
                    Some(checks::ExpandedClick::AskAgent { prompt, name }) => {
                        out.action = Some(ResultCardAction::AskAgent { prompt, name });
                    }
                    Some(checks::ExpandedClick::RunLocal {
                        name,
                        command,
                        was_failed,
                    }) => {
                        out.action = Some(ResultCardAction::RunLocal {
                            name,
                            command,
                            was_failed,
                        });
                    }
                    Some(checks::ExpandedClick::CancelLocalCheck) => {
                        out.action = Some(ResultCardAction::CancelLocalCheck);
                    }
                    Some(checks::ExpandedClick::OpenOutput(call_id)) => {
                        out.action = Some(ResultCardAction::OpenOutput(call_id));
                    }
                    None => {}
                }
            }
            if has_checks && has_files {
                drawer_divider(ui);
            }
            if has_files {
                out.card.file = changes_summary::file_rows(ui, view.id, view.cwd, view.files);
            }
            if has_footer {
                if has_checks || has_files || has_error {
                    drawer_divider(ui);
                }
                if let Some((provider, model, created_at)) = triggered_by {
                    triggered_by_row(
                        ui,
                        view.id,
                        provider,
                        model,
                        created_at,
                        folders.as_ref(),
                        view.cwd,
                        shell_info.filter(|_| last_updated.is_none()),
                    );
                } else if let Some(folders) = &folders {
                    folder_row(
                        ui,
                        view.id,
                        folders,
                        view.cwd,
                        shell_info.filter(|_| last_updated.is_none()),
                    );
                }
                if let Some(at) = last_updated {
                    last_updated_row(ui, view.id, at, shell_info);
                }
            }
        });
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FooterFolderKind {
    Session,
    Foreign(PathBuf),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FooterFolderBranch {
    dir: Option<PathBuf>,
    branches: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FooterFolderEntry {
    kind: FooterFolderKind,
    folders: Vec<FooterFolderBranch>,
    latest_branch: Option<String>,
    latest_rank: Option<(Option<OffsetDateTime>, usize)>,
    foreign: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FooterFolders {
    entries: Vec<FooterFolderEntry>,
    any_foreign: bool,
}

fn footer_folders_visible(data: &TurnResultData) -> bool {
    data.checks.iter().any(|row| row.dir.is_some())
}

fn footer_folders(rows: &[CheckRow]) -> Option<FooterFolders> {
    let mut entries: Vec<FooterFolderEntry> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(dir) = &row.dir else {
            continue;
        };
        let kind = match dir {
            CheckDir::Known(path) if row.foreign => FooterFolderKind::Foreign(path.clone()),
            CheckDir::Known(_) => FooterFolderKind::Session,
            CheckDir::Unknown => FooterFolderKind::Unknown,
        };
        let pos = entries
            .iter()
            .position(|entry| match (&entry.kind, &kind) {
                (FooterFolderKind::Session, FooterFolderKind::Session) => true,
                (FooterFolderKind::Foreign(a), FooterFolderKind::Foreign(b)) => a == b,
                (FooterFolderKind::Unknown, FooterFolderKind::Unknown) => true,
                _ => false,
            })
            .unwrap_or_else(|| {
                entries.push(FooterFolderEntry {
                    kind: kind.clone(),
                    folders: Vec::new(),
                    latest_branch: None,
                    latest_rank: None,
                    foreign: matches!(
                        kind,
                        FooterFolderKind::Foreign(_) | FooterFolderKind::Unknown
                    ),
                });
                entries.len() - 1
            });
        let entry = &mut entries[pos];
        match dir {
            CheckDir::Known(path) => {
                let folder = entry
                    .folders
                    .iter()
                    .position(|folder| folder.dir.as_ref() == Some(path))
                    .unwrap_or_else(|| {
                        entry.folders.push(FooterFolderBranch {
                            dir: Some(path.clone()),
                            branches: Vec::new(),
                        });
                        entry.folders.len() - 1
                    });
                if let Some(branch) = row.branch.as_deref().filter(|b| !b.is_empty()) {
                    if !entry.folders[folder]
                        .branches
                        .iter()
                        .any(|old| old == branch)
                    {
                        entry.folders[folder].branches.push(branch.to_string());
                    }
                }
            }
            CheckDir::Unknown => {
                if entry.folders.is_empty() {
                    entry.folders.push(FooterFolderBranch {
                        dir: None,
                        branches: Vec::new(),
                    });
                }
            }
        }
        let rank = (row.ended_at.or(row.started_at), index);
        if entry.latest_rank.as_ref().is_none_or(|old| rank > *old) {
            entry.latest_rank = Some(rank);
            entry.latest_branch = row.branch.clone().filter(|b| !b.is_empty());
        }
    }
    if entries.is_empty() {
        return None;
    }
    let any_foreign = entries.iter().any(|entry| entry.foreign);
    Some(FooterFolders {
        entries,
        any_foreign,
    })
}

fn footer_folder_display(path: &Path, cwd: &Path) -> String {
    if path == cwd {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    } else {
        checks::short_dir(path, Some(cwd))
    }
}

fn footer_entry_folder_text(entry: &FooterFolderEntry, cwd: &Path) -> String {
    match &entry.kind {
        FooterFolderKind::Unknown => String::new(),
        FooterFolderKind::Foreign(path) => footer_folder_display(path, cwd),
        FooterFolderKind::Session => {
            let paths: Vec<&Path> = entry
                .folders
                .iter()
                .filter_map(|folder| folder.dir.as_deref())
                .collect();
            let path = if paths.len() == 1 { paths[0] } else { cwd };
            footer_folder_display(path, cwd)
        }
    }
}

fn footer_folders_tooltip(folders: &FooterFolders, t: &crate::i18n::chat::Strings) -> String {
    let single = folders.entries.len() == 1;
    let mut lines = Vec::new();
    for entry in &folders.entries {
        match &entry.kind {
            FooterFolderKind::Unknown => {
                lines.push(if single {
                    t.checks_unknown_dir_tip.to_string()
                } else {
                    t.checks_folder_unknown.to_string()
                });
            }
            FooterFolderKind::Foreign(path) => {
                let branches: Vec<&str> = entry
                    .folders
                    .iter()
                    .flat_map(|folder| folder.branches.iter().map(String::as_str))
                    .collect();
                if branches.is_empty() {
                    lines.push(path.display().to_string());
                } else {
                    for branch in branches {
                        lines.push(format!("{} \u{00b7} {branch}", path.display()));
                    }
                }
                if single {
                    lines.push(t.checks_folder_foreign_note.to_string());
                }
            }
            FooterFolderKind::Session => {
                for folder in &entry.folders {
                    let Some(path) = &folder.dir else {
                        continue;
                    };
                    if folder.branches.is_empty() {
                        lines.push(path.display().to_string());
                    } else {
                        for branch in &folder.branches {
                            lines.push(format!("{} \u{00b7} {branch}", path.display()));
                        }
                    }
                }
            }
        }
    }
    lines.join("\n")
}

fn middle_truncate_with(text: &str, max_width: f32, measure: &dyn Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_string();
    }
    let ell = "\u{2026}";
    if max_width < measure(ell) {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 1 {
        return ell.to_string();
    }
    for keep in (1..chars.len()).rev() {
        let start = keep.div_ceil(2);
        let end = keep - start;
        let mut candidate: String = chars[..start].iter().collect();
        candidate.push('\u{2026}');
        candidate.extend(chars[chars.len() - end..].iter());
        if measure(&candidate) <= max_width {
            return candidate;
        }
    }
    ell.to_string()
}

fn end_truncate_with(text: &str, max_width: f32, measure: &dyn Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_string();
    }
    let ell = "\u{2026}";
    if max_width < measure(ell) {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (1..chars.len()).rev() {
        let mut candidate: String = chars[..keep].iter().collect();
        candidate.push('\u{2026}');
        if measure(&candidate) <= max_width {
            return candidate;
        }
    }
    ell.to_string()
}

fn fit_footer_label(
    folder: &str,
    branch: Option<&str>,
    max_width: f32,
    measure: &dyn Fn(&str) -> f32,
) -> String {
    let Some(branch) = branch.filter(|branch| !branch.is_empty()) else {
        return middle_truncate_with(folder, max_width, measure);
    };
    let suffix = format!(" \u{00b7} {} {branch}", icons::GIT_BRANCH);
    if measure(folder) + measure(&suffix) <= max_width {
        return format!("{folder}{suffix}");
    }
    let ell_width = measure("\u{2026}");
    let suffix_width = measure(&suffix);
    if max_width >= suffix_width + ell_width {
        let folder_budget = max_width - suffix_width;
        return format!(
            "{}{suffix}",
            middle_truncate_with(folder, folder_budget, measure)
        );
    }
    let prefix = if max_width >= ell_width {
        "\u{2026}"
    } else {
        ""
    };
    let prefix_width = measure(prefix);
    let sep = " \u{00b7} ";
    let branch_icon = format!("{} ", icons::GIT_BRANCH);
    let overhead = measure(sep) + measure(&branch_icon);
    let branch_budget = max_width - prefix_width - overhead;
    if branch_budget >= ell_width {
        let short_branch = end_truncate_with(branch, branch_budget, measure);
        format!("{prefix}{sep}{branch_icon}{short_branch}")
    } else {
        middle_truncate_with(folder, max_width, measure)
    }
}

fn paint_folder_span(
    ui: &mut egui::Ui,
    id: Uuid,
    rect: egui::Rect,
    folders: &FooterFolders,
    cwd: &Path,
) {
    if rect.width() < CHECK_DIR_ICON + 4.0 {
        return;
    }
    let response = ui.interact(
        rect,
        egui::Id::unique(("result_folder_row", id)),
        egui::Sense::hover(),
    );
    let t = &crate::i18n::t().chat;
    let font = TextStyle::Small.resolve(ui.style());
    let muted = theme::text_muted();
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - CHECK_DIR_ICON / 2.0),
        egui::Vec2::splat(CHECK_DIR_ICON),
    );
    let icon_color = if folders.any_foreign {
        theme::indicator_warn()
    } else {
        muted
    };
    controls::paint_centered_glyph(ui, icon_rect, icons::FOLDER, CHECK_DIR_ICON, icon_color);
    let text_x = icon_rect.right() + CHECK_DIR_GAP;
    let max_width = (rect.right() - text_x).max(0.0);
    let (folder, branch) = if folders.entries.len() == 1 {
        let entry = &folders.entries[0];
        let folder = match &entry.kind {
            FooterFolderKind::Unknown => t.checks_folder_unknown.to_string(),
            FooterFolderKind::Foreign(_) | FooterFolderKind::Session => {
                footer_entry_folder_text(entry, cwd)
            }
        };
        let branch = match entry.kind {
            FooterFolderKind::Unknown => None,
            _ => entry.latest_branch.as_deref(),
        };
        (folder, branch)
    } else {
        ((t.checks_folders_count)(folders.entries.len()), None)
    };
    let measure = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font.clone(), muted)
            .size()
            .x
    };
    let label = fit_footer_label(&folder, branch, max_width, &measure);
    let galley = ui.fonts_mut(|fonts| fonts.layout_no_wrap(label, font, muted));
    let clip = egui::Rect::from_min_max(
        egui::pos2(text_x, rect.top()),
        egui::pos2(rect.right(), rect.bottom()),
    );
    ui.painter().with_clip_rect(clip).galley(
        egui::pos2(text_x, rect.center().y - galley.size().y / 2.0),
        galley,
        muted,
    );
    let tooltip = footer_folders_tooltip(folders, t);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &tooltip));
    let _ = response.on_hover_text(tooltip);
}

fn folder_row(
    ui: &mut egui::Ui,
    id: Uuid,
    folders: &FooterFolders,
    cwd: &Path,
    shell_info: Option<ShellProxyInactiveReason>,
) {
    let width = ui.available_width().max(1.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, CHECK_DIR_HEIGHT), egui::Sense::hover());
    let mut folder_rect = rect;
    if let Some(reason) = shell_info {
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.right() - SHELL_INFO_ICON,
                rect.center().y - SHELL_INFO_ICON / 2.0,
            ),
            egui::Vec2::splat(SHELL_INFO_ICON),
        );
        paint_shell_proxy_info(
            ui,
            icon_rect,
            egui::Id::unique(("folder_shell_info", id)),
            reason,
        );
        folder_rect.max.x = (icon_rect.left() - SHELL_INFO_GAP).max(rect.left());
    }
    paint_folder_span(ui, id, folder_rect, folders, cwd);
}

/// The provider's CLI display name, as its provider implementation reports it.
fn provider_cli_name(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Claude => "Claude",
        ProviderId::Antigravity => "Antigravity",
        ProviderId::Codex => "Codex",
        ProviderId::OpenCode => "OpenCode",
        ProviderId::Grok => "Grok",
        ProviderId::Copilot => "Copilot",
        ProviderId::Local => "Local AI",
    }
}

/// The hairline between two drawer sections, with its surrounding room.
fn drawer_divider(ui: &mut egui::Ui) {
    let y = ui.cursor().top() + CHECKS_FILES_DIVIDER / 2.0;
    ui.painter().hline(
        ui.max_rect().x_range(),
        y,
        egui::Stroke::new(1.0, divider_color()),
    );
    ui.add_space(CHECKS_FILES_DIVIDER);
}

/// Subtle info badge beside check counts when the shell wrapper is inactive, and in the footer.
const SHELL_INFO_ICON: f32 = 14.0;
const SHELL_INFO_GAP: f32 = 6.0;

fn shell_proxy_tip(reason: ShellProxyInactiveReason) -> &'static str {
    let t = &crate::i18n::t().chat;
    match reason {
        ShellProxyInactiveReason::UnsupportedProvider => {
            t.checks_shell_wrapper_unsupported_provider
        }
        ShellProxyInactiveReason::UnsupportedShell => t.checks_shell_wrapper_unsupported_shell,
        ShellProxyInactiveReason::UnsupportedPlatform => {
            t.checks_shell_wrapper_unsupported_platform
        }
        ShellProxyInactiveReason::Unavailable => t.checks_shell_wrapper_probe_failed,
        ShellProxyInactiveReason::Disabled => t.checks_shell_wrapper_disabled,
    }
}

fn paint_shell_proxy_info(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    reason: ShellProxyInactiveReason,
) {
    let tip = shell_proxy_tip(reason);
    controls::paint_centered_glyph(ui, rect, icons::ABOUT, SHELL_INFO_ICON, theme::text_muted());
    let response = ui.interact(rect, id, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, tip));
    let _ = response.on_hover_text(tip);
}

/// The last drawer row: the CLI's 14 px mark, the model that ran the checks, optional inline
/// folder and branch, and the turn's completion clock right-aligned (with the full date on hover).
#[allow(clippy::too_many_arguments)]
fn triggered_by_row(
    ui: &mut egui::Ui,
    id: Uuid,
    provider: ProviderId,
    model: &str,
    created_at: OffsetDateTime,
    folders: Option<&FooterFolders>,
    cwd: &Path,
    shell_info: Option<ShellProxyInactiveReason>,
) {
    let width = ui.available_width().max(1.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, TRIGGERED_BY_HEIGHT), egui::Sense::hover());
    let t = &crate::i18n::t().chat;
    let full = (t.checks_triggered_by_tip)(provider_cli_name(provider), model);
    let icon_size = 14.0;
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - icon_size / 2.0),
        egui::Vec2::splat(icon_size),
    );
    let symbol = crate::chat::conversation::cli_symbol(ui.ctx(), provider);
    let has_icon = symbol.is_some();
    if let Some(texture) = symbol {
        egui::Image::new(&texture)
            .fit_to_exact_size(egui::Vec2::splat(icon_size))
            .paint_at(ui, icon_rect);
    }
    let label = if has_icon {
        (t.checks_triggered_by)(model)
    } else {
        full.clone()
    };
    let font = TextStyle::Small.resolve(ui.style());
    let muted = theme::text_muted();
    let labels = ui.memory_mut(|memory| {
        memory
            .caches
            .cache::<egui::cache::FrameCache<
                Option<(String, String, String)>,
                crate::chat::conversation::Clock,
            >>()
            .get(created_at)
            .clone()
    });
    let time_left = if let Some((_, full, date_time)) = labels {
        let galley =
            ui.fonts_mut(|fonts| fonts.layout_no_wrap(date_time.clone(), font.clone(), muted));
        let time_x = rect.right() - galley.size().x;
        let time_clip =
            egui::Rect::from_min_max(egui::pos2(time_x.max(rect.left()), rect.top()), rect.max);
        ui.painter().with_clip_rect(time_clip).galley(
            egui::pos2(time_x, rect.center().y - galley.size().y / 2.0),
            galley,
            muted,
        );
        let time_rect =
            egui::Rect::from_min_max(egui::pos2(time_x.max(rect.left()), rect.top()), rect.max);
        let time_response = ui.interact(
            time_rect,
            egui::Id::unique(("triggered_by_time", id)),
            egui::Sense::hover(),
        );
        time_response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &date_time));
        let _ = time_response.on_hover_text(full);
        time_x
    } else {
        rect.right()
    };
    let mut label_right = (time_left - 6.0).max(rect.left());
    if let Some(reason) = shell_info {
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(
                (label_right - SHELL_INFO_ICON).max(rect.left()),
                rect.center().y - SHELL_INFO_ICON / 2.0,
            ),
            egui::Vec2::splat(SHELL_INFO_ICON),
        );
        paint_shell_proxy_info(
            ui,
            icon_rect,
            egui::Id::unique(("triggered_by_shell_info", id)),
            reason,
        );
        label_right = (icon_rect.left() - SHELL_INFO_GAP).max(rect.left());
    }
    let text_x = if has_icon {
        icon_rect.right() + 5.0
    } else {
        rect.left()
    };
    let avail = (label_right - text_x).max(1.0);
    let label_max_w = if folders.is_some() {
        let natural_w = ui
            .painter()
            .layout_no_wrap(label.clone(), font.clone(), muted)
            .size()
            .x;
        let min_folder_room = 80.0_f32.min(avail * 0.45);
        if natural_w + min_folder_room > avail {
            (avail - min_folder_room).max(1.0)
        } else {
            natural_w.min(avail)
        }
    } else {
        avail
    };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = label_max_w;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    job.append(
        &label,
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: muted,
            ..Default::default()
        },
    );
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let triggered_end = (text_x + galley.size().x).min(label_right);
    let label_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.top()),
        egui::pos2(triggered_end, rect.bottom()),
    );
    let label_clip = egui::Rect::from_min_max(
        egui::pos2(text_x, rect.top()),
        egui::pos2(triggered_end, rect.bottom()),
    );
    ui.painter().with_clip_rect(label_clip).galley(
        egui::pos2(text_x, rect.center().y - galley.size().y / 2.0),
        galley,
        muted,
    );
    let label_response = ui.interact(
        label_rect,
        egui::Id::unique(("triggered_by_label", id)),
        egui::Sense::hover(),
    );
    label_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &full));
    let _ = label_response.on_hover_text(&full);
    if let Some(folders) = folders {
        let sep = " \u{00b7} ";
        let sep_galley = ui.fonts_mut(|fonts| fonts.layout_no_wrap(sep.to_owned(), font, muted));
        let sep_w = sep_galley.size().x;
        let folder_x = triggered_end + sep_w;
        if label_right - folder_x >= CHECK_DIR_ICON + 4.0 {
            ui.painter().galley(
                egui::pos2(triggered_end, rect.center().y - sep_galley.size().y / 2.0),
                sep_galley,
                muted,
            );
            let folder_rect = egui::Rect::from_min_max(
                egui::pos2(folder_x, rect.top()),
                egui::pos2(label_right, rect.bottom()),
            );
            paint_folder_span(ui, id, folder_rect, folders, cwd);
        }
    }
}

/// The second drawer footer line: when a local rerun last updated the checks, right-aligned
/// under the date above (with the full date on hover).
fn last_updated_row(
    ui: &mut egui::Ui,
    id: Uuid,
    at: OffsetDateTime,
    shell_info: Option<ShellProxyInactiveReason>,
) {
    let width = ui.available_width().max(1.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, LAST_UPDATED_HEIGHT), egui::Sense::hover());
    let font = TextStyle::Small.resolve(ui.style());
    let muted = theme::text_muted();
    let labels = ui.memory_mut(|memory| {
        memory
            .caches
            .cache::<egui::cache::FrameCache<
                Option<(String, String, String)>,
                crate::chat::conversation::Clock,
            >>()
            .get(at)
            .clone()
    });
    let Some((_, full, date_time)) = labels else {
        return;
    };
    let label = (crate::i18n::t().chat.checks_last_updated)(&date_time);
    let galley = ui.fonts_mut(|fonts| fonts.layout_no_wrap(label.clone(), font, muted));
    let x = rect.right() - galley.size().x;
    ui.painter().galley(
        egui::pos2(x, rect.center().y - galley.size().y / 2.0),
        galley,
        muted,
    );
    if let Some(reason) = shell_info {
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(
                (x - SHELL_INFO_GAP - SHELL_INFO_ICON).max(rect.left()),
                rect.center().y - SHELL_INFO_ICON / 2.0,
            ),
            egui::Vec2::splat(SHELL_INFO_ICON),
        );
        paint_shell_proxy_info(
            ui,
            icon_rect,
            egui::Id::unique(("last_updated_shell_info", id)),
            reason,
        );
    }
    let updated_rect =
        egui::Rect::from_min_max(egui::pos2(x.max(rect.left()), rect.top()), rect.max);
    let response = ui.interact(
        updated_rect,
        egui::Id::unique(("last_updated", id)),
        egui::Sense::hover(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
    let _ = response.on_hover_text(full);
}

/// Draws the result card: the turn's picture on top, one row below, and one arrow opening checks
/// then files. Picture-only mode keeps the picture and its optional files row.
pub fn show(ui: &mut egui::Ui, media: &MediaCache, view: CardView<'_>) -> CardOut {
    ui.horizontal_top(|ui| {
        // A card with checks reads as the checker's turn in the conversation.
        if view.mode.has_checks() {
            checker_avatar(ui, &view);
        } else {
            no_mark(ui);
        }
        beside_mark(ui, |ui| show_card(ui, media, view))
    })
    .inner
}

/// A card nobody signs, on the same left edge as the others.
pub(crate) fn unmarked<R>(ui: &mut egui::Ui, card: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        no_mark(ui);
        beside_mark(ui, card)
    })
    .inner
}

fn no_mark(ui: &mut egui::Ui) {
    mark_column(ui, 0.0);
}

/// Draws `card` after a mark, its edge exactly where a reply's backing starts.
fn beside_mark<R>(ui: &mut egui::Ui, card: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.add_space(-crate::settings::background::backing_reach(ui.ctx()));
    ui.vertical(card).inner
}

/// The checker's mark beside its card, where a CLI's mark sits beside a reply.
fn checker_avatar(ui: &mut egui::Ui, view: &CardView<'_>) {
    // As tall as the closed row, so the mark is level with it.
    let slot = mark_column(ui, changes_summary::CARD_ROW_HEIGHT);
    let rect = egui::Rect::from_center_size(slot.center(), egui::Vec2::splat(AVATAR));
    let on = view.checks_enabled || !view.current;
    // Outlined and sized like a CLI's mark; faded while checks are off.
    if let Some(tex) = xade_symbol(ui.ctx()) {
        egui::Image::new(&tex)
            .tint(egui::Color32::WHITE.gamma_multiply(if on { 1.0 } else { 0.35 }))
            .paint_at(ui, rect);
    }
}

fn show_card(ui: &mut egui::Ui, media: &MediaCache, view: CardView<'_>) -> CardOut {
    let mut out = CardOut::default();
    let t = &crate::i18n::t().chat;
    let pair_ba = match view.mode {
        CardMode::Full => view.data.shown_before_after(),
        CardMode::Row => None,
        CardMode::PictureOnly => view.data.before_after.as_ref(),
    };
    let single_spec = match view.mode {
        CardMode::Full => view
            .data
            .shown_last_visual()
            .map(|(key, title)| PictureSpec {
                key: key.clone(),
                title: title.to_string(),
                source: None,
                before_after: None,
            }),
        CardMode::Row => None,
        CardMode::PictureOnly => {
            view.data
                .last_visual
                .as_ref()
                .map(|(key, title, source)| PictureSpec {
                    key: key.clone(),
                    title: title.clone(),
                    source: source.clone(),
                    before_after: None,
                })
        }
    };
    let state_id = egui::Id::unique(("result_card_before", view.id));
    let show_before =
        pair_ba.is_some() && ui.data(|d| d.get_temp::<bool>(state_id)).unwrap_or(false);
    let before_spec = pair_ba.map(|ba| PictureSpec {
        key: ba.before.clone(),
        title: ba.before_title.clone(),
        source: None,
        before_after: Some((ba.before.clone(), ba.after.clone())),
    });
    let after_spec = pair_ba.map(|ba| PictureSpec {
        key: ba.after.clone(),
        title: ba.after_title.clone(),
        source: None,
        before_after: Some((ba.before.clone(), ba.after.clone())),
    });
    // Ask for every candidate picture even while it has no area yet.
    if let (Some(before), Some(after)) = (&before_spec, &after_spec) {
        media.show(ui.ctx(), &before.key, false, before.source.as_deref());
        media.show(ui.ctx(), &after.key, false, after.source.as_deref());
    } else if let Some(spec) = single_spec.as_ref() {
        media.show(ui.ctx(), &spec.key, false, spec.source.as_deref());
    }
    let pair_size = pair_ba.and_then(|_| card_picture_size(media, view.data, view.mode));
    let before_ready = before_spec
        .as_ref()
        .and_then(|spec| card_ready_size(media, spec));
    let after_ready = after_spec
        .as_ref()
        .and_then(|spec| card_ready_size(media, spec));
    let (selected_spec, show_switch) = match (&before_spec, &after_spec) {
        (Some(before), Some(after)) if pair_size.is_some() => {
            match (before_ready.is_some(), after_ready.is_some()) {
                (true, true) => (Some(if show_before { before } else { after }), true),
                (true, false) => (Some(before), false),
                (false, true) => (Some(after), false),
                (false, false) => (None, false),
            }
        }
        (Some(_), Some(_)) => (None, false),
        _ => (
            single_spec
                .as_ref()
                .filter(|spec| card_ready_size(media, spec).is_some()),
            false,
        ),
    };
    let selected_spec = selected_spec.cloned().map(|mut spec| {
        if !show_switch {
            spec.before_after = None;
        }
        spec
    });
    let selected_spec = selected_spec.as_ref();
    let avail = ui.available_width().max(1.0);
    let width_size = if before_spec.is_some() && after_spec.is_some() {
        pair_size
    } else {
        selected_spec.and_then(|spec| card_ready_size(media, spec))
    };
    let (card_width, area_height) = if let Some(size) = width_size {
        let fitted = fit_picture(size, avail);
        let min_width = avail.min(560.0);
        (
            fitted.x.max(min_width).min(avail),
            fitted.y.max(PICTURE_MIN_HEIGHT),
        )
    } else {
        (
            avail.min(changes_summary::CARD_MAX_WIDTH),
            PICTURE_MIN_HEIGHT,
        )
    };
    // Wider when the counts need it; they scroll only when there is no more room.
    let card_width = card_width.max(closed_row_width(ui, &view).min(avail));
    let has_row = view.mode.has_checks() || !view.files.is_empty();
    if selected_spec.is_none() && !has_row {
        return out;
    }
    let error_seen_id = egui::Id::unique(("local_check_error_open", view.id));
    if view.current && view.local_check_error.is_some() {
        let seen = ui
            .ctx()
            .data(|d| d.get_temp::<bool>(error_seen_id).unwrap_or(false));
        if !seen {
            changes_summary::set_expanded(ui.ctx(), view.id, true);
            ui.ctx().data_mut(|d| d.insert_temp(error_seen_id, true));
        }
    } else if view.local_check_error.is_none() {
        ui.ctx().data_mut(|d| d.remove::<bool>(error_seen_id));
    }
    let mut open = changes_summary::is_expanded(ui.ctx(), view.id);

    let (pic_out, content) =
        changes_summary::card_frame(ui, card_width, theme::card_fill(), |ui| {
            let mut pic_out = PictureOut::default();
            let pair = show_switch.then_some((t.result_before, t.result_after, show_before));
            if let Some(spec) = selected_spec {
                show_picture_content(
                    ui,
                    media,
                    spec,
                    view.id,
                    card_width,
                    area_height,
                    has_row,
                    pair,
                    &mut pic_out,
                );
                if let Some(choice) = pic_out.toggle_choice {
                    ui.data_mut(|d| d.insert_temp(state_id, choice == 0));
                }
            }
            let content = if has_row {
                match view.mode {
                    CardMode::Full | CardMode::Row => show_full_content(ui, &view, &mut open),
                    CardMode::PictureOnly => {
                        let card =
                            changes_summary::body(ui, view.id, view.cwd, view.files, view.source);
                        ContentOut { action: None, card }
                    }
                }
            } else {
                ContentOut::default()
            };
            (pic_out, content)
        });

    if let Some(spec) = pic_out.zoom {
        media.zoom(Zoom {
            key: spec.key,
            title: spec.title,
            source: spec.source.map(Into::into),
            owner: view.owner,
        });
    }
    if let Some(spec) = pic_out.point {
        let key = spec.key.clone();
        media.zoom(Zoom {
            key: key.clone(),
            title: spec.title,
            source: spec.source.map(Into::into),
            owner: view.owner,
        });
        let point_id = crate::chat::rich::message::lightbox_point_id(&key);
        if !media.points.is_active(point_id) {
            media.points.toggle(point_id);
        }
    }
    if let Some(spec) = pic_out.save {
        media.save(&spec.key, &spec.title, spec.source.as_deref());
    }
    if let Some(spec) = pic_out.open_window {
        media.open_preview(PreviewContent::Picture {
            owner: view.owner,
            title: spec.title,
            current: spec.key,
            before_after: spec.before_after,
        });
    }
    out.file = content.card.file;
    out.review = content.card.review;
    let mut action = content.action;
    if let Some(message) = content.card.scroll_to {
        action = Some(ResultCardAction::ScrollReview(message));
    }
    out.action = action;
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use xade_runtime::write_ledger::Owner;

    use time::Duration;

    fn msg(role: Role, text: &str, tool: Option<(&str, &str)>, payload: Option<&str>) -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id: xade_core::SessionId::new(),
            seq: 0,
            role,
            content_text: text.into(),
            thinking_text: None,
            tool_name: tool.map(|t| t.0.to_string()),
            tool_use_id: tool.map(|t| t.1.to_string()),
            tool_payload_json: payload.map(str::to_string),
            is_error: false,
            created_at: OffsetDateTime::now_utc(),
            provider_id: None,
            sender_handle: None,
            starts_turn: false,
        }
    }

    fn checks_row(status: CheckStatus, at: Option<OffsetDateTime>) -> CheckRow {
        CheckRow {
            status,
            name: "tests".into(),
            description: "cargo test".into(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: at,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        }
    }

    /// A finished turn with shell calls `(command, output, is_error)`, and an optional checks report.
    fn shell_turn(calls: &[(&str, &str, bool)], report: Option<&str>) -> Vec<Message> {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
        let mut turn = vec![msg(Role::User, "run", None, None)];
        for (i, (command, output, err)) in calls.iter().enumerate() {
            let id = format!("c{i}");
            let payload = serde_json::json!({"command": command}).to_string();
            let mut call = msg(Role::ToolCall, "", Some(("Bash", &id)), Some(&payload));
            call.created_at = base + Duration::seconds(i as i64 * 2);
            let mut res = msg(Role::ToolResult, output, Some(("Bash", &id)), None);
            res.is_error = *err;
            res.created_at = call.created_at + Duration::seconds(1);
            turn.push(call);
            turn.push(res);
        }
        let reply = match report {
            Some(report) => format!("done\n\n```checks\n{report}\n```"),
            None => "done".into(),
        };
        let mut assistant = msg(Role::Assistant, &reply, None, None);
        assistant.created_at = base + Duration::seconds(50);
        turn.push(assistant);
        turn
    }

    fn row_named<'a>(data: &'a TurnResultData, name: &str) -> &'a CheckRow {
        data.checks
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("no row {name}: {:?}", data.checks))
    }

    #[test]
    fn zoom_and_review_use_different_icons() {
        assert_ne!(icons::ZOOM, icons::CHANGES_REVIEW);
        assert_ne!(icons::ZOOM, icons::MAXIMIZE);
    }

    #[test]
    fn a_zero_test_run_is_grey_and_never_claims_a_pass() {
        let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        let report = "pass | tests | Tests | cargo test";
        let data = extract(
            &shell_turn(&[("cargo test", zero, false)], Some(report)),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
        assert!(data.checks[0].no_tests);
        assert_eq!(
            checks::row_tooltip(&data.checks[0], data.checks[0].status, None),
            "Reported by the model, not confirmed\n0 tests ran\nTests\ncargo test"
        );

        let passed = format!(
            "{zero}\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
        );
        let data = extract(
            &shell_turn(&[("cargo test", &passed, false)], Some(report)),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        assert!(!data.checks[0].no_tests);

        let data = extract(
            &shell_turn(
                &[("cargo test nope | tail -3", zero, false)],
                Some("pass | tests | Tests | cargo test nope"),
            ),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
        assert!(!data.checks[0].no_tests);
        assert!(
            !checks::row_tooltip(&data.checks[0], data.checks[0].status, None)
                .contains("0 tests ran")
        );

        let data = extract(
            &shell_turn(
                &[("cargo clippy && cargo test nope", zero, false)],
                Some("pass | lint | Lint | cargo clippy\npass | tests | Tests | cargo test nope"),
            ),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(row_named(&data, "lint").status, CheckStatus::Passed);
        assert_eq!(
            row_named(&data, "tests").status,
            CheckStatus::PassedReported
        );
        assert!(!row_named(&data, "lint").no_tests);
        assert!(row_named(&data, "tests").no_tests);

        let data = extract(
            &shell_turn(
                &[
                    (
                        "cargo test",
                        "test result: FAILED. 1 passed; 1 failed; finished",
                        true,
                    ),
                    ("cargo test nope", zero, false),
                ],
                Some("pass | tests | Tests | cargo test nope"),
            ),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert!(
            data.checks
                .iter()
                .any(|row| row.status == CheckStatus::Failed && row.detail == "cargo test"),
            "{:?}",
            data.checks
        );
    }

    fn subagent_run(
        command: &str,
        at: OffsetDateTime,
        ok: bool,
        output: &str,
    ) -> xade_core::SubagentShell {
        xade_core::SubagentShell {
            command: command.into(),
            started_at: (at.unix_timestamp_nanos() / 1_000_000) as i64,
            is_error: !ok,
            output: output.into(),
            cut: false,
            shell_run: None,
        }
    }

    fn delegated_turn(runs: &[xade_core::SubagentShell], report: &str) -> Vec<Message> {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let mut payload = None;
        xade_core::set_subagent_shell(&mut payload, runs);
        let mut call = msg(Role::ToolCall, "", Some(("Task", "task-1")), Some("{}"));
        call.created_at = base + Duration::seconds(5);
        let mut result = msg(
            Role::ToolResult,
            "done",
            Some(("Task", "task-1")),
            payload.as_deref(),
        );
        result.created_at = base + Duration::seconds(6);
        let mut reply = msg(
            Role::Assistant,
            &format!("done\n\n```checks\n{report}\n```"),
            None,
            None,
        );
        reply.created_at = base + Duration::seconds(7);
        vec![msg(Role::User, "go", None, None), call, result, reply]
    }

    #[test]
    fn subagent_shell_data_survives_a_store_reload() {
        use xade_store::{StoreReader, StoreWriter, WriteOp};

        let dir = std::env::temp_dir().join(format!("xade-subagent-store-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("xade.db");
        let writer = StoreWriter::spawn(&db).unwrap();
        let reader = StoreReader::open(&db).unwrap();
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let mut session = crate::chat::composer::test_support::vm(String::new()).session;
        session.id = xade_core::SessionId::new();
        let ok = subagent_run(
            "cargo test",
            base,
            true,
            "test result: ok. 5 passed; 0 failed",
        );
        let mut messages = delegated_turn(&[ok], "pass | tests | Tests | cargo test");
        for (i, message) in messages.iter_mut().enumerate() {
            message.session_id = session.id;
            message.seq = i as i64 + 1;
        }
        writer
            .send(WriteOp::UpsertWorkspace(xade_core::Workspace {
                id: session.workspace_id,
                root_path: dir.clone(),
                display_name: "w".into(),
                last_opened_at: OffsetDateTime::now_utc(),
                is_open: true,
            }))
            .unwrap();
        writer
            .send(WriteOp::InsertSessionWithMessages {
                session: session.clone(),
                messages,
            })
            .unwrap();
        writer.flush().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (_, loaded) = rt.block_on(reader.load_session(session.id)).unwrap();
        let data = extract(
            &loaded,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn picture_only_helpers_include_svgs_and_raw_pairs() {
        let svg = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"320\" height=\"160\"><rect width=\"320\" height=\"160\" fill=\"red\"/></svg>\n```";
        let turn = vec![
            msg(Role::User, "draw", None, None),
            msg(Role::Assistant, svg, None, None),
        ];
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(
            !data.has_picture(),
            "full card still takes real pictures only"
        );
        assert!(data.has_any_picture());
        assert!(matches!(
            data.last_visual,
            Some((MediaKey::Svg(_), _, Some(_)))
        ));
        let (key, _, source) = data.last_visual.as_ref().unwrap();
        let no_media = MediaCache::default();
        assert!(!data.picture_ready(&no_media, CardMode::PictureOnly));
        let ready = ready_media(&[(key.clone(), source.as_deref())]);
        assert!(data.picture_ready(&ready, CardMode::PictureOnly));
        assert_eq!(
            data.suppressed_media(&ready, CardMode::PictureOnly).len(),
            1
        );
    }

    #[test]
    fn visuals_keep_the_last_picture_and_only_explicit_before_after_alts() {
        let turn = vec![
            msg(Role::User, "show", None, None),
            msg(
                Role::Assistant,
                "![Before fix](before.png)\n\n![After fix](after.png)\n\n```svg\n<svg/>\n```",
                None,
                None,
            ),
        ];
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        let ba = data.before_after.as_ref().expect("both alts");
        assert_eq!(ba.before_title, "Before fix");
        assert_eq!(ba.after_title, "After fix");
        assert!(matches!(
            data.last_visual,
            Some((MediaKey::Svg(_), _, Some(_)))
        ));
        assert!(matches!(data.last_picture, Some((MediaKey::File(_), _))));

        let plain = vec![
            msg(Role::User, "show", None, None),
            msg(
                Role::Assistant,
                "![left](before.png)\n\n![right](after.png)",
                None,
                None,
            ),
        ];
        let data = extract(&plain, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.before_after.is_none(), "alt text is required");
        assert!(matches!(data.last_visual, Some((_, _, None))));
    }

    struct FitState {
        data: TurnResultData,
        files: Vec<FileChange>,
        media: MediaCache,
    }

    #[test]
    fn row_estimate_matches_the_drawn_height_closed_and_open() {
        use egui_kittest::kittest::Queryable;
        let data = TurnResultData {
            checks: vec![
                CheckRow {
                    status: CheckStatus::Passed,
                    name: "lint".into(),
                    description: "Lint".into(),
                    detail: "cargo clippy".into(),
                    detail_is_command: true,
                    started_at: None,
                    ended_at: None,
                    no_tests: false,
                    was_failing: false,
                    output_call: None,
                    tree: None,
                    dir: None,
                    foreign: false,
                    foreign_edited_after: false,
                    wrong_checkout: None,
                    branch: None,
                },
                CheckRow {
                    status: CheckStatus::Failed,
                    name: "e2e".into(),
                    description: "Runs".into(),
                    detail: "cargo test".into(),
                    detail_is_command: true,
                    started_at: None,
                    ended_at: None,
                    no_tests: false,
                    was_failing: false,
                    output_call: None,
                    tree: None,
                    dir: None,
                    foreign: false,
                    foreign_edited_after: false,
                    wrong_checkout: None,
                    branch: None,
                },
            ],
            ..TurnResultData::default()
        };
        let files: Vec<FileChange> = (0..6)
            .map(|i| FileChange {
                path: PathBuf::from(format!("/tmp/f{i}.rs")),
                added: 2,
                removed: 1,
                calls: Vec::new(),
                owner: Owner::Own,
            })
            .collect();
        let state = FitState {
            data,
            files,
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([700.0, 800.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut FitState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &state.files,
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: None,
                        },
                    );
                },
                state,
            );
        let drawn_height = |h: &egui_kittest::Harness<'static, FitState>| -> f32 {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        h.run_steps(2);
        let closed_est = row_estimate(
            &h.state().data,
            h.state().files.len(),
            false,
            false,
            CardMode::Full,
            &h.state().media,
        );
        let closed_drawn = drawn_height(&h);
        assert!(
            (closed_drawn - closed_est).abs() < 0.5,
            "closed drawn {closed_drawn} vs estimate {closed_est}"
        );
        h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .click();
        h.run_steps(2);
        let open_est = row_estimate(
            &h.state().data,
            h.state().files.len(),
            true,
            false,
            CardMode::Full,
            &h.state().media,
        );
        let open_drawn = drawn_height(&h);
        assert!(
            (open_drawn - open_est).abs() < 0.5,
            "open drawn {open_drawn} vs estimate {open_est}"
        );
    }

    #[test]
    fn row_estimate_matches_drawn_height_with_show_more_on() {
        use egui_kittest::kittest::Queryable;
        let files: Vec<FileChange> = (0..12)
            .map(|i| FileChange {
                path: PathBuf::from(format!("/tmp/f{i}.rs")),
                added: 2,
                removed: 1,
                calls: Vec::new(),
                owner: Owner::Own,
            })
            .collect();
        let state = FitState {
            data: TurnResultData::default(),
            files,
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([700.0, 800.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut FitState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &state.files,
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: None,
                        },
                    );
                },
                state,
            );
        h.run_steps(2);
        h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .click();
        h.run_steps(2);
        h.get_by_label_contains("Show 7 more").click();
        h.run_steps(2);
        let drawn = h
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                    Some(rect.rect.height())
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        let estimate = row_estimate(
            &h.state().data,
            h.state().files.len(),
            true,
            true,
            CardMode::Full,
            &h.state().media,
        );
        assert!(
            (drawn - estimate).abs() < 0.5,
            "show all drawn {drawn} vs estimate {estimate}"
        );
    }

    #[test]
    fn a_card_without_a_picture_caps_its_width_and_draws_the_expanded_divider() {
        use egui_kittest::kittest::Queryable;
        let make_harness = |width: f32| {
            let state = FitState {
                data: TurnResultData {
                    checks: vec![CheckRow {
                        status: CheckStatus::Passed,
                        name: "lint".into(),
                        description: "Lint".into(),
                        detail: "cargo clippy".into(),
                        detail_is_command: true,
                        started_at: None,
                        ended_at: None,
                        no_tests: false,
                        was_failing: false,
                        output_call: None,
                        tree: None,
                        dir: None,
                        foreign: false,
                        foreign_edited_after: false,
                        wrong_checkout: None,
                        branch: None,
                    }],
                    ..TurnResultData::default()
                },
                files: vec![FileChange {
                    path: PathBuf::from("/tmp/a.rs"),
                    added: 2,
                    removed: 1,
                    calls: Vec::new(),
                    owner: Owner::Own,
                }],
                media: MediaCache::default(),
            };
            egui_kittest::Harness::builder()
                .with_size([width, 600.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut FitState| {
                        let _ = show(
                            ui,
                            &state.media,
                            CardView {
                                id: Uuid::nil(),
                                data: &state.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &state.files,
                                source: Source::Edits,
                                reviewers: &[],
                                review: ReviewState::Idle,
                                owner: ShaderOwner::None,
                                mode: CardMode::Full,
                                checks_enabled: true,
                                current: true,
                                busy: false,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: true,
                                triggered_by: None,
                            },
                        );
                    },
                    state,
                )
        };
        let card_width = |h: &egui_kittest::Harness<'static, FitState>| -> f32 {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.width())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        let divider_lines = |h: &egui_kittest::Harness<'static, FitState>| -> usize {
            let [r, g, b, a] = theme::text().to_srgba_unmultiplied();
            let divider =
                egui::Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * 0.15).round() as u8);
            fn walk(shape: &egui::Shape, color: egui::Color32, out: &mut usize) {
                match shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == color && (points[0].y - points[1].y).abs() < 0.01 =>
                    {
                        *out += 1;
                    }
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            walk(shape, color, out);
                        }
                    }
                    _ => {}
                }
            }
            let mut out = 0;
            for clipped in &h.output().shapes {
                walk(&clipped.shape, divider, &mut out);
            }
            out
        };

        let mut h = make_harness(1400.0);
        h.run_steps(2);
        assert!(
            (card_width(&h) - changes_summary::CARD_MAX_WIDTH).abs() < 0.5,
            "closed width {}",
            card_width(&h)
        );
        assert_eq!(divider_lines(&h), 0, "no divider while collapsed");
        h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .click();
        h.run_steps(2);
        assert!(
            (card_width(&h) - changes_summary::CARD_MAX_WIDTH).abs() < 0.5,
            "open width stays capped: {}",
            card_width(&h)
        );
        assert!(divider_lines(&h) > 0, "divider painted while expanded");

        let mut narrow = make_harness(400.0);
        narrow.run_steps(2);
        let width = card_width(&narrow);
        assert!(width > 0.0 && width <= 400.0, "narrow width {width}");
    }

    #[test]
    fn the_divider_between_checks_and_files_is_drawn_only_with_both_and_counted() {
        use egui_kittest::kittest::Queryable;
        let check = CheckRow {
            status: CheckStatus::Passed,
            name: "lint".into(),
            description: "Lint".into(),
            detail: "cargo clippy".into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let file = FileChange {
            path: PathBuf::from("/tmp/a.rs"),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            owner: Owner::Own,
        };
        for (checks, files) in [(true, true), (true, false), (false, true)] {
            let state = FitState {
                data: TurnResultData {
                    checks: if checks { vec![check.clone()] } else { vec![] },
                    ..TurnResultData::default()
                },
                files: if files { vec![file.clone()] } else { vec![] },
                media: MediaCache::default(),
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size([700.0, 800.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut FitState| {
                        let _ = show(
                            ui,
                            &state.media,
                            CardView {
                                id: Uuid::nil(),
                                data: &state.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &state.files,
                                source: Source::Edits,
                                reviewers: &[],
                                review: ReviewState::Idle,
                                owner: ShaderOwner::None,
                                mode: CardMode::Full,
                                checks_enabled: true,
                                current: true,
                                busy: false,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: true,
                                triggered_by: None,
                            },
                        );
                    },
                    state,
                );
            h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                .click();
            h.run_steps(2);
            let lines: Vec<[egui::Pos2; 2]> = h
                .output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == divider_color() =>
                    {
                        Some(*points)
                    }
                    _ => None,
                })
                .collect();
            let both = checks && files;
            assert_eq!(lines.len(), 1 + usize::from(both), "{checks} {files}");
            if both {
                let [under_row, between] = [lines[0], lines[1]];
                assert!(between[0].y > under_row[0].y, "below the row");
                let inset = changes_summary::CARD_ROW_PAD;
                assert!((between[0].x - under_row[0].x - inset).abs() < 0.5);
                assert!((under_row[1].x - between[1].x - inset).abs() < 0.5);
            }
            let drawn = h
                .output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max);
            let estimate = row_estimate(
                &h.state().data,
                h.state().files.len(),
                true,
                false,
                CardMode::Full,
                &h.state().media,
            );
            assert!(
                (drawn - estimate).abs() < 0.5,
                "{checks} {files}: {drawn} vs {estimate}"
            );
        }
    }

    #[test]
    fn a_card_widens_to_show_every_count_and_scrolls_only_in_a_narrow_pane() {
        use egui_kittest::kittest::Queryable;
        use CheckStatus::*;
        let statuses = [
            Failed,
            Running,
            Passed,
            OutOfDate,
            NotConfirmed,
            Stopped,
            NotRun,
        ];
        // Three digits each, so that all seven are wider than the usual card.
        let checks: Vec<CheckRow> = (0..700)
            .map(|i| CheckRow {
                status: statuses[i % 7],
                name: format!("check {i}"),
                description: String::new(),
                detail: String::new(),
                detail_is_command: false,
                started_at: None,
                ended_at: None,
                no_tests: false,
                was_failing: false,
                output_call: None,
                tree: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
                branch: None,
            })
            .collect();
        for (pane, fits) in [(1600.0, true), (500.0, false)] {
            let state = FitState {
                data: TurnResultData {
                    checks: checks.clone(),
                    ..TurnResultData::default()
                },
                files: vec![FileChange {
                    path: PathBuf::from("/tmp/a.rs"),
                    added: 1,
                    removed: 0,
                    calls: Vec::new(),
                    owner: Owner::Own,
                }],
                media: MediaCache::default(),
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size([pane, 800.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut (FitState, f32)| {
                        // What the checker's avatar leaves the card.
                        state.1 = ui.available_width() - AVATAR - ui.spacing().item_spacing.x - 1.0;
                        let _ = show(
                            ui,
                            &state.0.media,
                            CardView {
                                id: Uuid::nil(),
                                data: &state.0.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &state.0.files,
                                source: Source::Edits,
                                reviewers: &[],
                                review: ReviewState::Idle,
                                owner: ShaderOwner::None,
                                mode: CardMode::Full,
                                checks_enabled: true,
                                current: true,
                                busy: false,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: true,
                                triggered_by: None,
                            },
                        );
                    },
                    (state, 0.0),
                );
            // The running spinner repaints forever: run frames, never settle.
            h.run_steps(3);
            let room = h.state().1;
            let card = h
                .output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.width())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max);
            let last = h.get_by_label("100 not run").rect();
            let files = h.get_by_label("1 file").rect();
            assert_eq!(last.right() <= files.left(), fits, "{last:?} {files:?}");
            if fits {
                assert!(card > changes_summary::CARD_MAX_WIDTH, "{card}");
                assert!(card < room, "no wider than needed: {card} of {room}");
            } else {
                assert!((card - room).abs() < 0.5, "capped: {card} of {room}");
            }
        }
    }

    #[test]
    fn row_estimate_uses_the_collapsed_height_and_expands_with_the_file_rows() {
        let base = TurnResultData::default();
        let no_media = MediaCache::default();
        let collapsed_one = row_estimate(&base, 1, false, false, CardMode::Full, &no_media);
        let collapsed_six = row_estimate(&base, 6, false, false, CardMode::Full, &no_media);
        assert_eq!(collapsed_one, 42.0);
        assert_eq!(
            collapsed_one, collapsed_six,
            "the list is collapsed by default"
        );
        let open_one = row_estimate(&base, 1, true, false, CardMode::Full, &no_media);
        let open_six = row_estimate(&base, 6, true, false, CardMode::Full, &no_media);
        assert!(open_one > collapsed_one, "{open_one} vs {collapsed_one}");
        assert!(open_six > open_one, "{open_six} vs {open_one}");
        assert!(
            open_six - open_one >= 24.0 * 4.0,
            "five visible rows and show more"
        );
        let dir = std::env::temp_dir().join(format!("xade-est-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let before = dir.join("before.png");
        let after = dir.join("after.png");
        image::RgbaImage::new(400, 200).save(&before).unwrap();
        image::RgbaImage::new(400, 200).save(&after).unwrap();
        let before_key = MediaKey::image(&before.to_string_lossy(), &dir);
        let after_key = MediaKey::image(&after.to_string_lossy(), &dir);
        let mut with_picture = base.clone();
        with_picture.before_after = Some(BeforeAfter {
            before: before_key.clone(),
            after: after_key.clone(),
            before_title: "Before".into(),
            after_title: "After".into(),
        });
        assert_eq!(
            row_estimate(&with_picture, 1, false, false, CardMode::Full, &no_media),
            collapsed_one,
            "a loading picture has no height yet"
        );
        let ready = ready_media(&[(before_key, None), (after_key, None)]);
        assert!(
            row_estimate(&with_picture, 1, false, false, CardMode::Full, &ready)
                >= collapsed_one + PICTURE_MAX_HEIGHT
        );

        let with_rows = |n: usize| {
            let mut data = base.clone();
            data.checks = (0..n)
                .map(|_| checks_row(CheckStatus::Passed, None))
                .collect();
            row_estimate(&data, 1, false, false, CardMode::Full, &no_media)
        };
        let with_rows_open = |n: usize| {
            let mut data = base.clone();
            data.checks = (0..n)
                .map(|_| checks_row(CheckStatus::Passed, None))
                .collect();
            row_estimate(&data, 1, true, false, CardMode::Full, &no_media)
        };
        assert!(
            with_rows_open(1) > with_rows(1),
            "expanded checks are taller"
        );
        assert!(
            with_rows_open(5) > with_rows_open(2),
            "each expanded check row adds height"
        );
        let picture_only = row_estimate(
            &with_picture,
            1,
            false,
            false,
            CardMode::PictureOnly,
            &ready,
        );
        assert!(picture_only > PICTURE_MAX_HEIGHT);
        assert!(picture_only < row_estimate(&with_picture, 2, true, false, CardMode::Full, &ready));
        assert_eq!(
            row_estimate(
                &with_picture,
                0,
                false,
                false,
                CardMode::PictureOnly,
                &no_media
            ),
            0.0,
            "a picture-only card with nothing ready draws nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ready_media(keys: &[(MediaKey, Option<&str>)]) -> MediaCache {
        let ctx = egui::Context::default();
        let media = MediaCache::default();
        for (key, source) in keys {
            media.show(&ctx, key, false, *source);
        }
        let loaded: Vec<_> = media
            .take_jobs()
            .into_iter()
            .filter_map(|job| job.run())
            .collect();
        for loaded in loaded {
            media.on_loaded(&ctx, loaded);
        }
        media
    }

    #[test]
    fn failed_pictures_are_not_suppressed_and_picture_only_draws_nothing_until_ready() {
        struct OnlyState {
            data: TurnResultData,
            media: MediaCache,
        }
        let dir = std::env::temp_dir().join(format!("xade-pic-only-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.png");
        let bad = dir.join("bad.png");
        image::RgbaImage::new(400, 200).save(&good).unwrap();
        std::fs::write(&bad, b"not an image").unwrap();
        let frames = |h: &egui_kittest::Harness<'static, OnlyState>| {
            h.output()
                .shapes
                .iter()
                .filter(|clipped| {
                    matches!(&clipped.shape,
                        egui::Shape::Rect(rect) if rect.fill == theme::card_fill())
                })
                .count()
        };
        let harness = |data: TurnResultData| {
            egui_kittest::Harness::builder()
                .with_size([700.0, 500.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut OnlyState| {
                        let _ = show(
                            ui,
                            &state.media,
                            CardView {
                                id: Uuid::nil(),
                                data: &state.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &[],
                                source: Source::Edits,
                                reviewers: &[],
                                review: ReviewState::Idle,
                                owner: ShaderOwner::None,
                                mode: CardMode::PictureOnly,
                                checks_enabled: true,
                                current: false,
                                busy: false,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: true,
                                triggered_by: None,
                            },
                        );
                    },
                    OnlyState {
                        data,
                        media: MediaCache::default(),
                    },
                )
        };

        let single = |path: &Path| TurnResultData {
            last_visual: Some((shot_key(path), "Shot".into(), None)),
            last_picture: Some((shot_key(path), "Shot".into())),
            ..TurnResultData::default()
        };
        let load = |h: &mut egui_kittest::Harness<'static, OnlyState>| {
            for _ in 0..8 {
                let jobs = h.state().media.take_jobs();
                if jobs.is_empty() {
                    h.run_steps(1);
                    continue;
                }
                let ctx = h.ctx.clone();
                let loaded: Vec<_> = jobs.into_iter().filter_map(|job| job.run()).collect();
                for loaded in loaded {
                    h.state().media.on_loaded(&ctx, loaded);
                }
                h.run_steps(1);
            }
            h.run_steps(1);
        };
        // Loading: requested, no frame, not suppressed from the message.
        let mut h = harness(single(&good));
        h.run_steps(1);
        let key = shot_key(&good);
        assert!(matches!(
            h.state().media.state(&key, false),
            Some(MediaState::Loading)
        ));
        assert_eq!(frames(&h), 0, "no frame while loading");
        assert_eq!(
            h.state()
                .data
                .suppressed_media(&h.state().media, CardMode::PictureOnly),
            vec![key.clone()],
            "loading stays hidden in the message while the card waits"
        );
        load(&mut h);
        assert_eq!(frames(&h), 1, "picture-only frame once ready");

        // Failed: no frame, and the message keeps its small error.
        let mut h = harness(single(&bad));
        h.run_steps(1);
        load(&mut h);
        let bad_key = shot_key(&bad);
        assert!(matches!(
            h.state().media.state(&bad_key, false),
            Some(MediaState::Failed(_))
        ));
        assert_eq!(frames(&h), 0, "no frame on a failed picture");
        assert!(
            h.state()
                .data
                .suppressed_media(&h.state().media, CardMode::PictureOnly)
                .is_empty(),
            "a failed picture is not suppressed"
        );
        assert!(h
            .state()
            .data
            .suppressed_media(&h.state().media, CardMode::Full)
            .is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_closed_row_counts_each_status_in_a_fixed_order() {
        use CheckStatus::*;
        // Out of order, with the two other ways of being unconfirmed.
        let statuses = [
            NotRun,
            Stopped,
            Ran,
            NotConfirmed,
            PassedReported,
            OutOfDate,
            Passed,
            Running,
            Failed,
            Passed,
        ];
        let rows: Vec<CheckRow> = statuses
            .iter()
            .enumerate()
            .map(|(i, status)| CheckRow {
                status: *status,
                name: format!("check {i}"),
                description: String::new(),
                detail: String::new(),
                detail_is_command: false,
                started_at: None,
                ended_at: None,
                no_tests: false,
                was_failing: false,
                output_call: None,
                tree: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
                branch: None,
            })
            .collect();
        let items = closed_items(&rows, &statuses, false, OffsetDateTime::UNIX_EPOCH, None);
        let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "1 failed",
                "1 running",
                "2 passed",
                "1 out of date",
                "3 not confirmed",
                "1 stopped",
                "1 not run"
            ]
        );
        assert_eq!(items[2].tooltip, "check 6\ncheck 9");
    }

    #[test]
    fn the_closed_row_tells_status_by_its_mark_alone() {
        for (status, dot, hollow) in [
            (CheckStatus::Failed, theme::indicator_danger(), false),
            (CheckStatus::Passed, theme::indicator_ok(), false),
            (CheckStatus::OutOfDate, theme::indicator_warn(), false),
            (CheckStatus::NotConfirmed, theme::indicator_idle(), false),
            (CheckStatus::NotRun, theme::indicator_idle(), true),
        ] {
            let look = check_look(status);
            assert_eq!((look.dot, look.hollow), (dot, hollow), "{status:?}");
            let row = |i: usize| CheckRow {
                status,
                name: format!("check {i}"),
                description: String::new(),
                detail: String::new(),
                detail_is_command: false,
                started_at: None,
                ended_at: None,
                no_tests: false,
                was_failing: false,
                output_call: None,
                tree: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
                branch: None,
            };
            let one = closed_items(
                &[row(0)],
                &[status],
                false,
                OffsetDateTime::UNIX_EPOCH,
                None,
            );
            assert!(one[0].label.starts_with("1 "), "{}", one[0].label);
            assert_eq!(one[0].tooltip, "check 0", "the names stay in the tip");
            let rows: Vec<CheckRow> = (0..5).map(row).collect();
            let group = closed_items(&rows, &[status; 5], false, OffsetDateTime::UNIX_EPOCH, None);
            assert_eq!(group.len(), 1);
            assert!(group[0].label.starts_with("5 "), "{}", group[0].label);
            assert_eq!(group[0].status, status);
        }
    }

    #[test]
    fn check_marks_are_whole_and_one_size_at_any_position() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            theme::apply(&ctx);
            // The scale applies from the next frame.
            ctx.run_ui(egui::RawInput::default(), |_| {})
                .textures_delta
                .clear();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert_eq!(ui.pixels_per_point(), scale);
                for i in 0..8 {
                    let at = egui::pos2(20.0 + i as f32 * 60.13, 20.0 + i as f32 * 30.37);
                    let rect = egui::Rect::from_min_size(at, egui::vec2(50.0, 24.0));
                    let item = ClosedItem {
                        status: if i % 2 == 0 {
                            CheckStatus::NotConfirmed
                        } else {
                            CheckStatus::NotRun
                        },
                        loading: false,
                        label: "lint".into(),
                        tooltip: "lint".into(),
                    };
                    paint_closed_item(ui, rect, egui::Id::unique(("mark", i)), &item);
                    let rect = rect.translate(egui::vec2(0.0, 300.0));
                    checks_off_item(ui, rect, egui::Id::unique(("off", i)), "off", "tip", true);
                }
            });
            out.textures_delta.clear();
            let mut marks = 0;
            for clipped in &out.shapes {
                if let egui::Shape::Circle(c) = &clipped.shape {
                    marks += 1;
                    let outer = c.radius + c.stroke.width;
                    assert_eq!(outer, CHECK_DOT / 2.0);
                    let drawn = egui::Rect::from_center_size(
                        c.center,
                        egui::Vec2::splat(2.0 * outer + 1.0),
                    );
                    assert!(clipped.clip_rect.contains_rect(drawn), "cut at x{scale}");
                }
            }
            assert_eq!(marks, 16);
        }
    }

    fn gpu_renderer() -> egui_kittest::wgpu::WgpuTestRenderer {
        let render_state = egui_kittest::wgpu::create_render_state(
            egui_kittest::wgpu::default_wgpu_setup(),
            eframe::egui_wgpu::RendererOptions::PREDICTABLE,
        );
        assert!(
            vessel::init_gpu(&render_state),
            "vessel GPU pipeline installs"
        );
        egui_kittest::wgpu::WgpuTestRenderer::from_render_state(render_state)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ShotCard {
        Result,
        PictureOnly,
        DocsOnly,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ShotPic {
        BrightPair,
        BrightSingle,
        Tall,
        None,
        Loading,
        Error,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ShotReview {
        Idle,
        Running,
        Done,
        Stale,
    }

    struct ShotState {
        data: TurnResultData,
        files: Vec<FileChange>,
        reviewers: Vec<(ProviderId, &'static str)>,
        review: ReviewState<'static>,
        owner: ShaderOwner,
        media: MediaCache,
        card: ShotCard,
        over_bg: bool,
        margin: f32,
        checks_enabled: bool,
        current: bool,
    }

    struct ShotConfig {
        name: &'static str,
        mode: theme::Mode,
        width: f32,
        margin: f32,
        card: ShotCard,
        pic: ShotPic,
        checks_off: bool,
        review: ShotReview,
        bg: Option<&'static str>,
        load_media: bool,
        hovered: bool,
        opened: bool,
    }

    fn shot_fill(image: &mut image::RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 4]) {
        for y in y0..y1.min(image.height()) {
            for x in x0..x1.min(image.width()) {
                image.put_pixel(x, y, image::Rgba(color));
            }
        }
    }

    fn shot_bright_file(dir: &Path) -> PathBuf {
        let path = std::env::temp_dir().join(format!("xade-card-a2-bright-{}.png", Uuid::new_v4()));
        let reference = dir.join("design-a-clearer.png");
        if let Ok(image) = image::open(&reference) {
            let image = image.to_rgba8();
            let tile = image::imageops::crop_imm(&image, 0, 0, 768, 492).to_image();
            let crop = image::imageops::crop_imm(&tile, 200, 110, 500, 250).to_image();
            crop.save(&path).unwrap();
        } else {
            let mut image =
                image::RgbaImage::from_pixel(500, 250, image::Rgba([247, 245, 240, 255]));
            for (i, x) in [24u32, 188, 352].into_iter().enumerate() {
                shot_fill(&mut image, x, 20, x + 128, 108, [255, 255, 255, 255]);
                shot_fill(
                    &mut image,
                    x + 12,
                    82,
                    x + 80 + i as u32 * 20,
                    86,
                    [249, 115, 22, 255],
                );
            }
            for (i, x) in [36u32, 102, 168, 250, 332, 414].into_iter().enumerate() {
                let h = 30 + (i as u32 * 17) % 64;
                shot_fill(&mut image, x, 232 - h, x + 50, 232, [250, 190, 160, 255]);
            }
            image.save(&path).unwrap();
        }
        path
    }

    fn shot_tall_file() -> PathBuf {
        let path = std::env::temp_dir().join(format!("xade-card-a2-tall-{}.png", Uuid::new_v4()));
        let mut image = image::RgbaImage::from_pixel(300, 900, image::Rgba([249, 247, 243, 255]));
        shot_fill(&mut image, 0, 0, 300, 56, [248, 115, 62, 255]);
        for i in 0..4 {
            let y = 78 + i * 185;
            shot_fill(&mut image, 18, y, 282, y + 160, [255, 255, 255, 255]);
            shot_fill(&mut image, 34, y + 22, 180, y + 40, [50, 55, 65, 255]);
            shot_fill(
                &mut image,
                34,
                y + 62,
                266 - i * 28,
                y + 72,
                [249, 115, 22, 255],
            );
            shot_fill(&mut image, 34, y + 92, 240, y + 100, [203, 205, 210, 255]);
            shot_fill(&mut image, 34, y + 112, 210, y + 140, [240, 231, 223, 255]);
        }
        image.save(&path).unwrap();
        path
    }

    fn shot_key(path: &Path) -> MediaKey {
        MediaKey::image(
            &path.to_string_lossy(),
            path.parent().expect("picture folder"),
        )
    }

    fn shot_checks(review: ShotReview) -> Vec<CheckRow> {
        let row = |status: CheckStatus, name: &str, description: &str, detail: &str| CheckRow {
            status,
            name: name.into(),
            description: description.into(),
            detail: detail.into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        if review == ShotReview::Stale {
            vec![
                row(
                    CheckStatus::Failed,
                    "e2e",
                    "Runs the browser suite",
                    "cargo test -p xade --test e2e",
                ),
                row(
                    CheckStatus::OutOfDate,
                    "unit tests",
                    "Unit tests",
                    "cargo test -p xade",
                ),
                row(
                    CheckStatus::NotRun,
                    "full suite",
                    "Full test suite",
                    "not run yet",
                ),
            ]
        } else {
            vec![
                row(
                    CheckStatus::Failed,
                    "e2e",
                    "Runs the browser suite",
                    "cargo test -p xade --test e2e",
                ),
                row(
                    CheckStatus::Passed,
                    "linter",
                    "No style problems",
                    "cargo fmt --check",
                ),
                row(
                    CheckStatus::Passed,
                    "card tests",
                    "Result card tests",
                    "cargo test -p xade card",
                ),
                row(
                    CheckStatus::NotRun,
                    "full suite",
                    "Full test suite",
                    "not run yet",
                ),
            ]
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shot_data(
        pic: ShotPic,
        checks_off: bool,
        review: ShotReview,
        bright: &Path,
        tall: &Path,
        bad: &Path,
    ) -> TurnResultData {
        let mut data = TurnResultData {
            checks_off,
            checks: if checks_off {
                Vec::new()
            } else {
                shot_checks(review)
            },
            ..TurnResultData::default()
        };
        match pic {
            ShotPic::BrightPair => {
                let key = shot_key(bright);
                data.before_after = Some(BeforeAfter {
                    before: key.clone(),
                    after: key.clone(),
                    before_title: "Before the dashboard update".into(),
                    after_title: "After the dashboard update".into(),
                });
                data.last_visual = Some((key.clone(), "Dashboard".into(), None));
                data.last_picture = Some((key, "Dashboard".into()));
            }
            ShotPic::BrightSingle => {
                let key = shot_key(bright);
                data.last_visual = Some((key.clone(), "Dashboard".into(), None));
                data.last_picture = Some((key, "Dashboard".into()));
            }
            ShotPic::Tall => {
                let key = shot_key(tall);
                data.last_visual = Some((key.clone(), "Phone screen".into(), None));
                data.last_picture = Some((key, "Phone screen".into()));
            }
            ShotPic::Loading => {
                let key = shot_key(bright);
                data.last_visual = Some((key.clone(), "Dashboard".into(), None));
                data.last_picture = Some((key, "Dashboard".into()));
            }
            ShotPic::Error => {
                let key = shot_key(bad);
                data.last_visual = Some((key.clone(), "Dashboard".into(), None));
                data.last_picture = Some((key, "Dashboard".into()));
            }
            ShotPic::None => {}
        }
        data
    }

    fn shot_files() -> Vec<FileChange> {
        vec![
            FileChange {
                path: PathBuf::from("/tmp/a.rs"),
                added: 64,
                removed: 12,
                calls: Vec::new(),
                owner: Owner::Own,
            },
            FileChange {
                path: PathBuf::from("/tmp/b.rs"),
                added: 48,
                removed: 19,
                calls: Vec::new(),
                owner: Owner::Own,
            },
            FileChange {
                path: PathBuf::from("/tmp/c.rs"),
                added: 16,
                removed: 0,
                calls: Vec::new(),
                owner: Owner::Own,
            },
        ]
    }

    fn shot_load_media(h: &mut egui_kittest::Harness<'static, ShotState>) {
        for _ in 0..10 {
            let jobs = h.state().media.take_jobs();
            if jobs.is_empty() {
                h.run_steps(1);
                continue;
            }
            let ctx = h.ctx.clone();
            let loaded: Vec<_> = jobs.into_iter().filter_map(|job| job.run()).collect();
            for loaded in loaded {
                h.state().media.on_loaded(&ctx, loaded);
            }
            h.run_steps(1);
        }
    }

    fn shot_outline_bottom(shape: &egui::Shape, color: egui::Color32) -> Option<f32> {
        match shape {
            egui::Shape::Rect(rect) if rect.stroke.width > 0.0 && rect.stroke.color == color => {
                Some(rect.rect.max.y)
            }
            egui::Shape::Vec(shapes) => shapes
                .iter()
                .filter_map(|shape| shot_outline_bottom(shape, color))
                .reduce(f32::max),
            _ => None,
        }
    }

    #[test]
    fn a_tiny_picture_is_never_drawn_in_a_card() {
        use egui_kittest::kittest::{NodeT as _, Queryable};
        let dir = std::env::temp_dir().join(format!("xade-card-tiny-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let tiny = dir.join("tiny.png");
        let edge = dir.join("edge.png");
        image::RgbaImage::new(64, 64).save(&tiny).unwrap();
        image::RgbaImage::new(240, 120).save(&edge).unwrap();
        let harness = |path: &Path, label: &str| {
            let key = shot_key(path);
            let data = TurnResultData {
                last_visual: Some((key.clone(), label.into(), None)),
                last_picture: Some((key, label.into())),
                ..TurnResultData::default()
            };
            let state = ShotState {
                data,
                files: shot_files(),
                reviewers: Vec::new(),
                review: ReviewState::Idle,
                owner: ShaderOwner::None,
                media: MediaCache::default(),
                card: ShotCard::Result,
                over_bg: false,
                margin: 24.0,
                checks_enabled: true,
                current: true,
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size([760.0, 500.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut ShotState| {
                        let rect = ui
                            .max_rect()
                            .shrink2(egui::vec2(state.margin, state.margin));
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        );
                        child.set_width(rect.width());
                        let _ = show(
                            &mut child,
                            &state.media,
                            CardView {
                                id: Uuid::new_v4(),
                                data: &state.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &state.files,
                                source: Source::Edits,
                                reviewers: &state.reviewers,
                                review: state.review,
                                owner: state.owner,
                                mode: CardMode::Full,
                                checks_enabled: true,
                                current: true,
                                busy: false,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: true,
                                triggered_by: None,
                            },
                        );
                    },
                    state,
                );
            h.run_steps(1);
            shot_load_media(&mut h);
            h.run_steps(2);
            h
        };

        // Under 240x120: loaded, but never drawn in the card.
        let h = harness(&tiny, "Tiny icon");
        assert!(h.query_by_label("Tiny icon").is_none());
        assert!(h
            .query_by_label(crate::i18n::EN.chat.rich_canvas_open_window)
            .is_none());
        assert!(h.query_by_label("3 files").is_some());

        // At the exact 240x120 edge it is drawn.
        let h = harness(&edge, "Edge icon");
        assert!(h
            .query_all_by_label("Edge icon")
            .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Image)
            .is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "writes result card screenshots when XADE_SHOT_DIR is set"]
    fn card_a2_screenshots() {
        let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let bright = shot_bright_file(&dir);
        let tall = shot_tall_file();
        let bad = temp.path().join("bad.png");
        std::fs::write(&bad, b"not an image").unwrap();
        let cases = [
            ShotConfig {
                name: "dark",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "light",
                mode: theme::Mode::Light,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "abyss",
                mode: theme::Mode::Abyss,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: Some(crate::settings::background::BUILTIN_ABYSS),
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "sunset",
                mode: theme::Mode::Sunset,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: Some(crate::settings::background::BUILTIN_SUNSET),
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "hovered",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: true,
                opened: false,
            },
            ShotConfig {
                name: "opened",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: true,
            },
            ShotConfig {
                name: "narrow-dark",
                mode: theme::Mode::Dark,
                width: 392.0,
                margin: 16.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "narrow-light",
                mode: theme::Mode::Light,
                width: 392.0,
                margin: 16.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "wide-chat",
                mode: theme::Mode::Dark,
                width: 1200.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "tall-phone",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::Tall,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "no-picture",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::None,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: false,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "checks-off",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: true,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "review-running",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Running,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "review-done",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Done,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "out-of-date",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::BrightPair,
                checks_off: false,
                review: ShotReview::Stale,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "picture-only",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::PictureOnly,
                pic: ShotPic::BrightSingle,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "docs-only",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::DocsOnly,
                pic: ShotPic::None,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: false,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "loading",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::Loading,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: false,
                hovered: false,
                opened: false,
            },
            ShotConfig {
                name: "image-error",
                mode: theme::Mode::Dark,
                width: 760.0,
                margin: 24.0,
                card: ShotCard::Result,
                pic: ShotPic::Error,
                checks_off: false,
                review: ShotReview::Idle,
                bg: None,
                load_media: true,
                hovered: false,
                opened: false,
            },
        ];
        for cfg in cases {
            theme::set_palette(cfg.mode, theme::Palette::preset(cfg.mode));
            let bg_image = cfg.bg.map(|source| {
                let request = crate::settings::background::Request {
                    source: source.to_string(),
                    data_dir: temp.path().to_path_buf(),
                    window: theme::bg_window(),
                    text: theme::text(),
                    user: theme::text_user(),
                    muted: theme::text_muted(),
                };
                crate::settings::background::load(&request).expect("load built-in background")
            });
            let mut data = shot_data(cfg.pic, cfg.checks_off, cfg.review, &bright, &tall, &bad);
            if cfg.card == ShotCard::PictureOnly {
                data.checks.clear();
            }
            let mut reviewers = vec![(ProviderId::Codex, "Codex")];
            if cfg.card == ShotCard::DocsOnly {
                reviewers = vec![(ProviderId::Codex, "Codex")];
            }
            let review = match cfg.review {
                ShotReview::Idle => ReviewState::Idle,
                ShotReview::Running => ReviewState::Running {
                    provider: ProviderId::Codex,
                    name: "Codex",
                },
                ShotReview::Done => ReviewState::Done {
                    name: "Codex",
                    message: Uuid::nil(),
                    stale: false,
                },
                ShotReview::Stale => ReviewState::Done {
                    name: "Codex",
                    message: Uuid::nil(),
                    stale: true,
                },
            };
            let files = if cfg.card == ShotCard::PictureOnly {
                Vec::new()
            } else {
                shot_files()
            };
            let state = ShotState {
                data,
                files,
                reviewers,
                review,
                owner: ShaderOwner::None,
                media: MediaCache::default(),
                card: cfg.card,
                over_bg: cfg.bg.is_some(),
                margin: cfg.margin,
                checks_enabled: !cfg.checks_off,
                current: cfg.card == ShotCard::Result,
            };
            let mode = cfg.mode;
            let mut h = egui_kittest::Harness::builder()
                .with_size([cfg.width, 1200.0])
                .with_context_setup(move |ctx| {
                    theme::set_palette(mode, theme::Palette::preset(mode));
                    theme::apply(ctx);
                })
                .renderer(gpu_renderer())
                .build_ui_state(
                    |ui, state: &mut ShotState| {
                        ui.painter()
                            .rect_filled(ui.max_rect(), 0.0, theme::bg_window());
                        if state.over_bg {
                            crate::settings::background::paint(ui, ui.max_rect(), None);
                        }
                        let rect = ui
                            .max_rect()
                            .shrink2(egui::vec2(state.margin, state.margin));
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        );
                        child.set_width(rect.width());
                        match state.card {
                            ShotCard::Result => {
                                let _ = show(
                                    &mut child,
                                    &state.media,
                                    CardView {
                                        id: Uuid::nil(),
                                        data: &state.data,
                                        cwd: Path::new("/tmp"),
                                        workspace_last_edit: None,
                                        app_started_at: OffsetDateTime::UNIX_EPOCH,
                                        files: &state.files,
                                        source: Source::Edits,
                                        reviewers: &state.reviewers,
                                        review: state.review,
                                        owner: state.owner,
                                        mode: CardMode::Full,
                                        checks_enabled: state.checks_enabled,
                                        current: state.current,
                                        busy: false,
                                        checks_loading: false,
                                        running_checks: &[],
                                        local_check_name: None,
                                        run_all: false,
                                        local_check_error: None,
                                        can_ask_agent: true,
                                        triggered_by: None,
                                    },
                                );
                            }
                            ShotCard::PictureOnly => {
                                let _ = show(
                                    &mut child,
                                    &state.media,
                                    CardView {
                                        id: Uuid::nil(),
                                        data: &state.data,
                                        cwd: Path::new("/tmp"),
                                        workspace_last_edit: None,
                                        app_started_at: OffsetDateTime::UNIX_EPOCH,
                                        files: &state.files,
                                        source: Source::Edits,
                                        reviewers: &state.reviewers,
                                        review: state.review,
                                        owner: state.owner,
                                        mode: CardMode::PictureOnly,
                                        checks_enabled: true,
                                        current: false,
                                        busy: false,
                                        checks_loading: false,
                                        running_checks: &[],
                                        local_check_name: None,
                                        run_all: false,
                                        local_check_error: None,
                                        can_ask_agent: true,
                                        triggered_by: None,
                                    },
                                );
                            }
                            ShotCard::DocsOnly => {
                                let _ = changes_summary::show_with_review(
                                    &mut child,
                                    Uuid::nil(),
                                    Path::new("/tmp"),
                                    &state.files,
                                    Source::Edits,
                                    &state.reviewers,
                                );
                            }
                        }
                    },
                    state,
                );
            if let Some(image) = bg_image {
                crate::settings::background::set_at_once(&h.ctx, image);
            } else {
                crate::settings::background::set(&h.ctx, None);
            }
            h.run_steps(1);
            if cfg.load_media {
                shot_load_media(&mut h);
            }
            h.run_steps(2);
            if cfg.hovered {
                h.hover_at(egui::pos2(cfg.width / 2.0, cfg.margin + 60.0));
                h.run_steps(2);
            }
            if cfg.opened {
                use egui_kittest::kittest::Queryable;
                h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                    .click();
                h.run_steps(2);
            }
            let image = h.render().expect("render card");
            let scale = image.width() as f32 / cfg.width;
            let outline = theme::border_card();
            let card_bottom = h
                .output()
                .shapes
                .iter()
                .filter_map(|clipped| shot_outline_bottom(&clipped.shape, outline))
                .reduce(f32::max)
                .unwrap_or(cfg.width);
            let crop_h = ((card_bottom + cfg.margin) * scale)
                .ceil()
                .clamp(1.0, image.height() as f32) as u32;
            let cropped = image::imageops::crop_imm(&image, 0, 0, image.width(), crop_h).to_image();
            cropped
                .save(dir.join(format!("card-a2-{}.png", cfg.name)))
                .unwrap();
        }
        theme::set_palette(theme::Mode::Dark, theme::Palette::preset(theme::Mode::Dark));
        crate::settings::background::set(&egui::Context::default(), None);
        let _ = std::fs::remove_file(bright);
        let _ = std::fs::remove_file(tall);
    }

    #[test]
    fn clicking_anywhere_on_the_result_row_toggles_without_stealing_button_clicks() {
        use egui_kittest::kittest::Queryable;
        struct State {
            data: TurnResultData,
            files: Vec<FileChange>,
            media: MediaCache,
            checks_enabled: bool,
            last_action: Option<ResultCardAction>,
        }
        let data = TurnResultData {
            checks: vec![CheckRow {
                status: CheckStatus::Passed,
                name: "lint".into(),
                description: "Lint".into(),
                detail: "cargo clippy".into(),
                detail_is_command: true,
                started_at: None,
                ended_at: None,
                no_tests: false,
                was_failing: false,
                output_call: None,
                tree: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
                branch: None,
            }],
            ..TurnResultData::default()
        };
        let files = vec![FileChange {
            path: PathBuf::from("/tmp/a.rs"),
            added: 2,
            removed: 1,
            calls: Vec::new(),
            owner: Owner::Own,
        }];
        let state = State {
            data,
            files,
            media: MediaCache::default(),
            checks_enabled: true,
            last_action: None,
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([700.0, 400.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut State| {
                    let out = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &state.files,
                            source: Source::Edits,
                            mode: CardMode::Row,
                            review: ReviewState::Idle,
                            reviewers: &[],
                            owner: ShaderOwner::None,
                            checks_enabled: state.checks_enabled,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: None,
                        },
                    );
                    if let Some(action) = out.action {
                        state.last_action = Some(action);
                    }
                },
                state,
            );
        h.run_steps(2);
        assert!(h.query_by_label_contains("a.rs").is_none());

        // Clicking a check badge opens the card.
        h.get_by_label("1 passed").click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("a.rs").is_some());

        // Clicking the file count closes the card.
        h.get_by_label("1 file").click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("a.rs").is_none());
    }

    #[test]
    fn later_svgs_do_not_hide_the_last_real_screenshot_or_fix_target() {
        let svg = "```svg\n<svg/>\n```";
        let shot = vec![
            msg(Role::User, "show", None, None),
            msg(
                Role::Assistant,
                &format!("![shot](/w/shot.png)\n\n{svg}"),
                None,
                None,
            ),
        ];
        let data = extract(&shot, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.before_after.is_none());
        let (key, title) = data.shown_last_visual().expect("screenshot kept");
        assert_eq!(key, &MediaKey::image("/w/shot.png", Path::new("/w")));
        assert_eq!(title, "shot");

        let pair = vec![
            msg(Role::User, "show", None, None),
            msg(
                Role::Assistant,
                &format!("![Before fix](/w/before.png)\n\n![After fix](/w/after.png)\n\n{svg}"),
                None,
                None,
            ),
        ];
        let data = extract(&pair, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.shown_before_after().is_some());
        let no_media = MediaCache::default();
        assert_eq!(
            data.suppressed_media(&no_media, CardMode::Full),
            vec![
                MediaKey::image("/w/before.png", Path::new("/w")),
                MediaKey::image("/w/after.png", Path::new("/w")),
            ]
        );

        let only_svg = vec![
            msg(Role::User, "draw", None, None),
            msg(Role::Assistant, svg, None, None),
        ];
        let data = extract(
            &only_svg,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert!(!data.has_picture());
        assert!(data.shown_last_visual().is_none());
        assert!(data.suppressed_media(&no_media, CardMode::Full).is_empty());
        assert!(matches!(
            data.last_visual,
            Some((MediaKey::Svg(_), _, Some(_)))
        ));
    }

    #[test]
    fn checks_off_only_runs_checks_on_an_idle_current_card() {
        use egui_kittest::kittest::{NodeT as _, Queryable};
        struct OffState {
            data: TurnResultData,
            files: Vec<FileChange>,
            media: MediaCache,
            current: bool,
            busy: bool,
            action: Option<ResultCardAction>,
            card_open: bool,
        }
        let harness = |current: bool, busy: bool| {
            let state = OffState {
                data: TurnResultData {
                    checks_off: true,
                    ..TurnResultData::default()
                },
                files: Vec::new(),
                media: MediaCache::default(),
                current,
                busy,
                action: None,
                card_open: false,
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size([700.0, 500.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut OffState| {
                        let out = show(
                            ui,
                            &state.media,
                            CardView {
                                id: Uuid::nil(),
                                data: &state.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &state.files,
                                source: Source::Edits,
                                reviewers: &[],
                                review: ReviewState::Idle,
                                owner: ShaderOwner::None,
                                mode: CardMode::Full,
                                checks_enabled: false,
                                current: state.current,
                                busy: state.busy,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: state.current && !state.busy,
                                triggered_by: None,
                            },
                        );
                        state.card_open = changes_summary::is_expanded(ui.ctx(), Uuid::nil());
                        if let Some(action) = out.action {
                            state.action = Some(action);
                        }
                    },
                    state,
                );
            h.run_steps(2);
            h
        };

        let mut h = harness(true, true);
        assert_eq!(
            h.query_all_by_label("Checks off")
                .next()
                .unwrap()
                .accesskit_node()
                .role(),
            egui::accesskit::Role::Label
        );
        h.get_by_label("Checks off").click();
        h.run_steps(2);
        assert_eq!(h.state().action, None);
        assert!(h.state().card_open, "disabled click toggles the card");

        let mut h = harness(true, false);
        assert_eq!(
            h.query_all_by_label("Checks off")
                .next()
                .unwrap()
                .accesskit_node()
                .role(),
            egui::accesskit::Role::Button
        );
        h.get_by_label("Checks off").click();
        h.run_steps(2);
        assert_eq!(h.state().action, Some(ResultCardAction::RunChecks));
        assert!(!h.state().card_open);

        let mut h = harness(false, false);
        h.get_by_label("Checks off").click();
        h.run_steps(2);
        assert_eq!(h.state().action, None);
    }

    #[test]
    #[ignore = "prints card frame timings; run with --ignored --nocapture"]
    fn card_frame_timing() {
        let data = TurnResultData {
            checks: (0..20)
                .map(|i| CheckRow {
                    status: CheckStatus::Passed,
                    name: format!("check {i}"),
                    description: "A description of what the check verifies".into(),
                    detail: format!(
                        "cargo test -p xade --lib chat::result_card::some_long_test_name_{i} -- --exact --nocapture --quiet --test-threads=1"
                    ),
                    detail_is_command: true,
                    started_at: None,
                    ended_at: None,
                    no_tests: false,
                    was_failing: false,
                    output_call: None,
                    tree: None,
                    dir: None,
                    foreign: false,
                    foreign_edited_after: false,
                    wrong_checkout: None,
                    branch: None,
                })
                .collect(),
            ..TurnResultData::default()
        };
        let files: Vec<FileChange> = (0..40)
            .map(|i| FileChange {
                path: PathBuf::from(format!(
                    "/tmp/workspace/a/very/deeply/nested/directory/for/testing/measurement/file_number_{i:02}_with_a_long_name.rs"
                )),
                added: 2,
                removed: 1,
                calls: Vec::new(),
                owner: Owner::Own,
            })
            .collect();
        let state = FitState {
            data,
            files,
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([760.0, 1200.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut FitState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &state.files,
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: None,
                        },
                    );
                },
                state,
            );
        let median = |mut samples: Vec<std::time::Duration>| {
            samples.sort();
            samples[samples.len() / 2]
        };
        // 3 closed warm-up frames.
        h.run_steps(3);
        // (a) first frame after expanding.
        changes_summary::set_expanded(&h.ctx, Uuid::nil(), true);
        let start = std::time::Instant::now();
        h.step();
        let expand_first = start.elapsed();
        // (b) median of 30 steady expanded frames with "Show more" on.
        h.ctx.data_mut(|d| {
            d.insert_temp(egui::Id::unique(("changes_rows_all", Uuid::nil())), true);
        });
        h.run_steps(2);
        let mut steady = Vec::with_capacity(30);
        for _ in 0..30 {
            let start = std::time::Instant::now();
            h.step();
            steady.push(start.elapsed());
        }
        // (c) median of 30 frames whose width changes by 1 px each.
        let mut resized = Vec::with_capacity(30);
        for i in 0..30 {
            h.set_size(egui::vec2(760.0 + i as f32, 1200.0));
            let start = std::time::Instant::now();
            h.step();
            resized.push(start.elapsed());
        }
        let width_slowest = resized.iter().copied().max().unwrap_or_default();
        let width_median = median(resized);
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
        println!(
            "card_frame_timing expand_first={:.3}ms steady_median={:.3}ms width_median={:.3}ms width_slowest={:.3}ms",
            ms(expand_first),
            ms(median(steady)),
            ms(width_median),
            ms(width_slowest),
        );
    }

    #[test]
    fn fix_failed_button_shows_only_on_an_idle_current_card_with_a_failed_check() {
        use egui_kittest::kittest::Queryable;
        struct ButtonState {
            data: TurnResultData,
            media: MediaCache,
            current: bool,
            busy: bool,
            action: Option<ResultCardAction>,
        }
        let harness = |status: Option<CheckStatus>, current: bool, busy: bool| {
            let checks = status
                .map(|status| {
                    vec![CheckRow {
                        status,
                        name: "tests".into(),
                        description: "Runs tests".into(),
                        detail: "cargo test".into(),
                        detail_is_command: true,
                        started_at: None,
                        ended_at: None,
                        no_tests: false,
                        was_failing: false,
                        output_call: None,
                        tree: None,
                        dir: None,
                        foreign: false,
                        foreign_edited_after: false,
                        wrong_checkout: None,
                        branch: None,
                    }]
                })
                .unwrap_or_default();
            let state = ButtonState {
                data: TurnResultData {
                    checks,
                    ..Default::default()
                },
                media: MediaCache::default(),
                current,
                busy,
                action: None,
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size([700.0, 500.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    |ui, state: &mut ButtonState| {
                        let out = show(
                            ui,
                            &state.media,
                            CardView {
                                id: Uuid::nil(),
                                data: &state.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &[],
                                source: Source::Edits,
                                reviewers: &[],
                                review: ReviewState::Idle,
                                owner: ShaderOwner::None,
                                mode: CardMode::Full,
                                checks_enabled: true,
                                current: state.current,
                                busy: state.busy,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: state.current && !state.busy,
                                triggered_by: None,
                            },
                        );
                        if let Some(action) = out.action {
                            state.action = Some(action);
                        }
                    },
                    state,
                );
            h.run_steps(2);
            h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                .click();
            h.run_steps(2);
            h
        };

        let mut h = harness(Some(CheckStatus::Failed), true, false);
        assert!(h.query_by_label("Fix failed").is_some());
        h.get_by_label("Fix failed").click();
        h.run_steps(2);
        let Some(ResultCardAction::FixFailed { prompt }) = &h.state().action else {
            panic!("no fix action: {:?}", h.state().action);
        };
        assert!(prompt.starts_with("Fix these failed checks:\n- tests: `cargo test`\n\n"));

        for (status, current, busy) in [
            (Some(CheckStatus::Failed), false, false),
            (Some(CheckStatus::Failed), true, true),
            (Some(CheckStatus::Passed), true, false),
            (None, true, false),
        ] {
            let h = harness(status, current, busy);
            assert!(
                h.query_by_label("Fix failed").is_none(),
                "{status:?} current={current} busy={busy}"
            );
        }
    }

    #[test]
    fn script_chip_still_opens_the_script_when_output_is_clickable() {
        use egui_kittest::kittest::Queryable;
        struct ScriptState {
            data: TurnResultData,
            media: MediaCache,
        }
        let detail = "cat > /tmp/a <<'EOF'\nhi\nEOF\ncargo test";
        let state = ScriptState {
            data: TurnResultData {
                checks: vec![CheckRow {
                    status: CheckStatus::Passed,
                    name: "tests".into(),
                    description: String::new(),
                    detail: detail.into(),
                    detail_is_command: true,
                    started_at: None,
                    ended_at: None,
                    no_tests: false,
                    was_failing: false,
                    output_call: Some("c0".into()),
                    tree: None,
                    dir: None,
                    foreign: false,
                    foreign_edited_after: false,
                    wrong_checkout: None,
                    branch: None,
                }],
                ..Default::default()
            },
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([700.0, 500.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut ScriptState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &[],
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: None,
                        },
                    );
                },
                state,
            );
        h.run_steps(2);
        h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .click();
        h.run_steps(2);
        h.get_by_label_contains("script (4 lines)").click();
        h.run_steps(2);
        assert_eq!(
            crate::chat::checks::take_open_scripts(&h.ctx),
            vec![("script.sh".to_string(), detail.to_string())]
        );
    }

    #[test]
    fn closed_check_items_include_the_command_duration() {
        let start = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let row = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: Some(start),
            ended_at: Some(start + Duration::seconds(125)),
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        let items = closed_items(
            &[row],
            &[CheckStatus::Passed],
            false,
            OffsetDateTime::UNIX_EPOCH,
            None,
        );
        assert_eq!(
            items[0].tooltip,
            "tests\nCommand took 2m 05s, including any approval wait"
        );
    }

    #[test]
    #[ignore = "writes Phase 3a proof screenshots when XADE_SHOT_DIR is set"]
    fn phase_3a_screenshots() {
        use egui_kittest::kittest::Queryable;
        let Some(dir) = std::env::var_os("XADE_SHOT_DIR").map(PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        let start = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let failed = TurnResultData {
            checks: shot_checks(ShotReview::Idle),
            ..TurnResultData::default()
        };
        let was_failing = TurnResultData {
            checks: vec![CheckRow {
                status: CheckStatus::Passed,
                name: "unit tests".into(),
                description: "Library tests".into(),
                detail: "cargo test -p xade --lib".into(),
                detail_is_command: true,
                started_at: Some(start),
                ended_at: Some(start + Duration::seconds(42)),
                no_tests: false,
                was_failing: true,
                output_call: Some("c0".into()),
                tree: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
                branch: None,
            }],
            ..TurnResultData::default()
        };
        let variants = [("failed-button", failed), ("was-failing", was_failing)];
        for (variant, data) in variants {
            for (suffix, mode) in [("dark", theme::Mode::Dark), ("light", theme::Mode::Light)] {
                let width = 760.0;
                let state = ShotState {
                    data: data.clone(),
                    files: shot_files(),
                    reviewers: Vec::new(),
                    review: ReviewState::Idle,
                    owner: ShaderOwner::None,
                    media: MediaCache::default(),
                    card: ShotCard::Result,
                    over_bg: false,
                    margin: 24.0,
                    checks_enabled: true,
                    current: true,
                };
                let mut h = egui_kittest::Harness::builder()
                    .with_size([width, 1200.0])
                    .with_context_setup(move |ctx| {
                        theme::set_palette(mode, theme::Palette::preset(mode));
                        theme::apply(ctx);
                    })
                    .renderer(gpu_renderer())
                    .build_ui_state(
                        |ui, state: &mut ShotState| {
                            ui.painter()
                                .rect_filled(ui.max_rect(), 0.0, theme::bg_window());
                            let rect = ui
                                .max_rect()
                                .shrink2(egui::vec2(state.margin, state.margin));
                            let mut child = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
                            );
                            child.set_width(rect.width());
                            let _ = show(
                                &mut child,
                                &state.media,
                                CardView {
                                    id: Uuid::nil(),
                                    data: &state.data,
                                    cwd: Path::new("/tmp"),
                                    workspace_last_edit: None,
                                    app_started_at: OffsetDateTime::UNIX_EPOCH,
                                    files: &state.files,
                                    source: Source::Edits,
                                    reviewers: &state.reviewers,
                                    review: state.review,
                                    owner: state.owner,
                                    mode: CardMode::Full,
                                    checks_enabled: state.checks_enabled,
                                    current: state.current,
                                    busy: false,
                                    checks_loading: false,
                                    running_checks: &[],
                                    local_check_name: None,
                                    run_all: false,
                                    local_check_error: None,
                                    can_ask_agent: true,
                                    triggered_by: None,
                                },
                            );
                        },
                        state,
                    );
                crate::settings::background::set(&h.ctx, None);
                h.run_steps(2);
                h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                    .click();
                h.run_steps(2);
                let image = h.render().expect("render card");
                let scale = image.width() as f32 / width;
                let outline = theme::border_card();
                let card_bottom = h
                    .output()
                    .shapes
                    .iter()
                    .filter_map(|clipped| shot_outline_bottom(&clipped.shape, outline))
                    .reduce(f32::max)
                    .unwrap_or(width);
                let crop_h = ((card_bottom + 24.0) * scale)
                    .ceil()
                    .clamp(1.0, image.height() as f32) as u32;
                let cropped =
                    image::imageops::crop_imm(&image, 0, 0, image.width(), crop_h).to_image();
                cropped
                    .save(dir.join(format!("phase3a-{variant}-{suffix}.png")))
                    .unwrap();
            }
        }
        theme::set_palette(theme::Mode::Dark, theme::Palette::preset(theme::Mode::Dark));
        crate::settings::background::set(&egui::Context::default(), None);
    }

    #[test]
    fn narrow_check_row_tooltip_shows_command_duration_and_open_output() {
        use egui_kittest::kittest::Queryable;
        struct TipState {
            data: TurnResultData,
            media: MediaCache,
        }
        let start = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let state = TipState {
            data: TurnResultData {
                checks: vec![CheckRow {
                    status: CheckStatus::Passed,
                    name: "tests".into(),
                    description: "Runs tests".into(),
                    detail: "cargo test -p xade --lib".into(),
                    detail_is_command: true,
                    started_at: Some(start),
                    ended_at: Some(start + Duration::seconds(42)),
                    no_tests: false,
                    was_failing: false,
                    output_call: Some("c0".into()),
                    tree: None,
                    dir: None,
                    foreign: false,
                    foreign_edited_after: false,
                    wrong_checkout: None,
                    branch: None,
                }],
                ..Default::default()
            },
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([380.0, 500.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut TipState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &[],
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: None,
                        },
                    );
                },
                state,
            );
        h.run_steps(2);
        h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .click();
        h.run_steps(2);
        assert!(
            h.query_by_label_contains("cargo test -p xade --lib")
                .is_none(),
            "the command chip is hidden at narrow widths"
        );
        let left = h.get_by_label_contains("Passed  tests").rect();
        h.hover_at(left.center());
        h.run_steps(45);
        fn text(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        text(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &h.output().shapes {
            text(&clipped.shape, &mut texts);
        }
        let painted = texts.join("\n");
        let command = "cargo test -p xade --lib";
        let duration = "Command took 42s, including any approval wait";
        let action = "Open output";
        let c = painted.find(command).unwrap_or_else(|| panic!("{painted}"));
        let d = painted
            .find(duration)
            .unwrap_or_else(|| panic!("{painted}"));
        let a = painted.find(action).unwrap_or_else(|| panic!("{painted}"));
        assert!(c < d && d < a, "{painted}");
    }

    #[test]
    fn evaluate_and_the_desktop_path_give_equal_rows_for_card_cases_reports() {
        use crate::chat::conversation::card_cases;
        let pictures = card_cases::Pictures::new();
        for case in card_cases::CASES {
            let turn = card_cases::messages(case, &pictures);
            let provider = if case.antigravity {
                ProviderId::Antigravity
            } else {
                ProviderId::Claude
            };
            let mut state = xade_proof::CheckState::default();
            let summary = xade_proof::evaluate(
                &turn,
                provider,
                &HashSet::new(),
                Path::new("/tmp"),
                &mut state,
            );
            let data = extract(&turn, Path::new("/tmp"), provider, &HashSet::new());
            assert_eq!(data.checks, summary.checks, "{}: checks", case.name);
            assert_eq!(
                data.background, summary.background,
                "{}: background",
                case.name
            );
            assert_eq!(
                data.checks_cut, summary.checks_cut,
                "{}: checks_cut",
                case.name
            );
            assert_eq!(data.view, summary.view, "{}: view", case.name);
            assert_eq!(
                data.checks_off, summary.checks_off,
                "{}: checks_off",
                case.name
            );
            assert_eq!(data.reported, summary.reported, "{}: reported", case.name);
            assert_eq!(
                data.saw_failure, summary.saw_failure,
                "{}: saw_failure",
                case.name
            );
        }
    }

    struct RunCardState {
        data: TurnResultData,
        media: MediaCache,
        current: bool,
        busy: bool,
        running_checks: Vec<String>,
        checks_loading: bool,
        workspace_last_edit: Option<LastEdit>,
        app_started_at: OffsetDateTime,
        run_all: bool,
        action: Option<ResultCardAction>,
    }

    fn run_card_harness(
        data: TurnResultData,
        current: bool,
        busy: bool,
    ) -> egui_kittest::Harness<'static, RunCardState> {
        run_card_harness_with_checks(data, current, busy, Vec::new())
    }

    fn run_card_harness_with_checks(
        data: TurnResultData,
        current: bool,
        busy: bool,
        running_checks: Vec<String>,
    ) -> egui_kittest::Harness<'static, RunCardState> {
        run_card_harness_state(
            data,
            current,
            busy,
            running_checks,
            false,
            None,
            OffsetDateTime::UNIX_EPOCH,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run_card_harness_state(
        data: TurnResultData,
        current: bool,
        busy: bool,
        running_checks: Vec<String>,
        checks_loading: bool,
        workspace_last_edit: Option<LastEdit>,
        app_started_at: OffsetDateTime,
    ) -> egui_kittest::Harness<'static, RunCardState> {
        let state = RunCardState {
            data,
            media: MediaCache::default(),
            current,
            busy,
            running_checks,
            checks_loading,
            workspace_last_edit,
            app_started_at,
            run_all: false,
            action: None,
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([760.0, 600.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut RunCardState| {
                    let out = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: state.workspace_last_edit,
                            app_started_at: state.app_started_at,
                            files: &[],
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: state.current,
                            busy: state.busy,
                            checks_loading: state.checks_loading,
                            running_checks: if state.current {
                                &state.running_checks
                            } else {
                                &[]
                            },
                            local_check_name: None,
                            run_all: state.run_all,
                            local_check_error: None,
                            can_ask_agent: state.current
                                && !state.busy
                                && state.running_checks.is_empty(),
                            triggered_by: None,
                        },
                    );
                    if let Some(action) = out.action {
                        state.action = Some(action);
                    }
                },
                state,
            );
        h.run_steps(2);
        h
    }

    #[test]
    fn run_all_shows_in_the_closed_row_only_with_something_to_run() {
        use egui_kittest::kittest::{NodeT as _, Queryable};
        let t = crate::i18n::EN.chat;
        let commandless = CheckRow {
            detail_is_command: false,
            ..run_row(CheckStatus::NotRun, "suite", "before release")
        };
        for rows in [
            vec![run_row(CheckStatus::Passed, "build", "cargo build")],
            vec![commandless.clone()],
        ] {
            let h = run_card_harness(
                TurnResultData {
                    checks: rows,
                    ..Default::default()
                },
                true,
                false,
            );
            assert!(h.query_by_label(t.checks_run_all_tip).is_none());
        }

        let mut h = run_card_harness(
            TurnResultData {
                checks: vec![
                    run_row(CheckStatus::Failed, "tests", "cargo test"),
                    run_row(CheckStatus::Passed, "build", "cargo build"),
                    run_row(CheckStatus::NotRun, "lint", "cargo clippy"),
                    commandless,
                ],
                ..Default::default()
            },
            true,
            false,
        );
        h.get_by_label(t.checks_run_all_tip).click();
        h.run_steps(2);
        let request =
            |name: &str, command: &str, was_failed| crate::app::local_check::LocalCheckRequest {
                name: name.to_string(),
                command: command.to_string(),
                was_failed,
            };
        assert_eq!(
            h.state().action,
            Some(ResultCardAction::RunAll(vec![
                request("tests", "cargo test", true),
                request("lint", "cargo clippy", false),
            ]))
        );

        h.get_by_label(t.result_show_checks_files).click();
        h.state_mut().run_all = true;
        h.state_mut().running_checks = vec!["tests".to_string()];
        h.run_steps(2);
        assert!(h.query_by_label(t.checks_run_all_tip).is_none());
        let queued = (t.checks_run_local_tip)("lint", "cargo clippy");
        assert!(h.get_by_label(&queued).accesskit_node().is_disabled());
        h.state_mut().action = None;
        h.get_by_label(&queued).click();
        h.run_steps(2);
        assert_eq!(h.state().action, None, "a queued row cannot be started");
        h.get_by_label(t.checks_cancel_all_tip).click();
        h.run_steps(2);
        assert_eq!(h.state().action, Some(ResultCardAction::CancelLocalCheck));
    }

    fn run_row(status: CheckStatus, name: &str, detail: &str) -> CheckRow {
        CheckRow {
            status,
            name: name.into(),
            description: String::new(),
            detail: detail.into(),
            detail_is_command: true,
            started_at: None,
            ended_at: None,
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        }
    }

    #[test]
    fn card_vessel_state_segments_passes_and_failures_by_row_share() {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
        let print = xade_proof::TreePrint {
            files: [1; 16],
            locks: [2; 16],
        };
        let passed = || checks_row(CheckStatus::Passed, None);
        let failed = || checks_row(CheckStatus::Failed, None);
        let stale = || checks_row(CheckStatus::Passed, Some(OffsetDateTime::UNIX_EPOCH));
        let loading_row = || {
            let mut row = checks_row(CheckStatus::Passed, Some(OffsetDateTime::UNIX_EPOCH));
            row.tree = Some(print);
            row
        };
        let named = |name: &str, status: CheckStatus| CheckRow {
            name: name.into(),
            ..checks_row(status, None)
        };
        let names = |list: &[&str]| {
            list.iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>()
        };
        let state = |rows: &[CheckRow], loading: bool, running: &[&str]| {
            card_vessel_state(rows, None, base, loading, &names(running))
        };
        let want = |green_end: f32, fill_end: f32| vessel::VesselTargets {
            green_end,
            fill_end,
        };

        assert_eq!(state(&[], false, &[]), want(0.0, 0.0), "no rows is empty");
        assert_eq!(
            state(&[passed(), passed()], false, &[]),
            want(1.0, 1.0),
            "all passed is all green"
        );
        assert_eq!(
            state(
                &[passed(), checks_row(CheckStatus::NotRun, None)],
                false,
                &[]
            ),
            want(0.5, 0.5),
            "passed plus skipped is half green"
        );
        assert_eq!(
            state(&[passed(), failed()], false, &[]),
            want(0.5, 1.0),
            "passed plus failed is half green and full"
        );
        assert_eq!(
            state(&[failed()], false, &[]),
            want(0.0, 1.0),
            "a failure fills red"
        );
        let wrong = CheckRow {
            wrong_checkout: Some(PathBuf::from("/wt")),
            branch: None,
            ..passed()
        };
        assert_eq!(
            state(&[wrong], false, &[]),
            want(0.0, 0.0),
            "a wrong-checkout pass is not green"
        );
        assert_eq!(
            state(&[named("e2e", CheckStatus::Failed)], false, &["e2e"]),
            want(0.0, 0.0),
            "rerunning a failed row moves it out of red"
        );
        assert_eq!(
            state(
                &[passed(), named("e2e", CheckStatus::Failed)],
                false,
                &["e2e"]
            ),
            want(0.5, 0.5),
            "rerunning a failed row leaves only the finished pass"
        );
        assert_eq!(
            state(
                &[passed(), named("e2e", CheckStatus::Passed)],
                false,
                &["e2e"]
            ),
            want(1.0, 1.0),
            "a row that passed is finished even while its name stays listed"
        );
        assert_eq!(
            state(&[passed(), stale()], false, &[]),
            want(0.5, 0.5),
            "a stale row leaves its share empty"
        );
        assert_eq!(
            state(&[stale()], false, &[]),
            want(0.0, 0.0),
            "only a stale row is empty"
        );
        assert_eq!(
            state(&[passed(), loading_row()], true, &[]),
            want(0.5, 0.5),
            "a loading row leaves its share empty"
        );
        assert_eq!(
            state(&[loading_row()], true, &[]),
            want(0.0, 0.0),
            "only a loading row is empty"
        );
        assert_eq!(
            state(&[failed(), stale(), loading_row()], true, &[]),
            want(0.0, 1.0 / 3.0),
            "a failure counts red even beside stale or loading rows"
        );
        for other in [
            CheckStatus::PassedReported,
            CheckStatus::NotConfirmed,
            CheckStatus::NotRun,
            CheckStatus::OutOfDate,
            CheckStatus::Running,
            CheckStatus::Ran,
            CheckStatus::Stopped,
        ] {
            assert_eq!(
                state(&[passed(), checks_row(other, None)], false, &[]),
                want(0.5, 0.5),
                "{other:?} leaves its share empty"
            );
        }
    }

    #[test]
    fn single_vessel_height_matches_estimate_open_closed_and_modes() {
        use egui_kittest::kittest::Queryable;
        let data = TurnResultData {
            checks: vec![checks_row(CheckStatus::Passed, None)],
            ..Default::default()
        };
        let files = vec![FileChange {
            path: PathBuf::from("/tmp/a.rs"),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            owner: Owner::Own,
        }];
        let make = |data: TurnResultData, files: Vec<FileChange>, mode: CardMode| {
            let state = FitState {
                data,
                files,
                media: MediaCache::default(),
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size([700.0, 800.0])
                .with_context_setup(theme::apply)
                .build_ui_state(
                    move |ui, state: &mut FitState| {
                        let _ = show(
                            ui,
                            &state.media,
                            CardView {
                                id: Uuid::nil(),
                                data: &state.data,
                                cwd: Path::new("/tmp"),
                                workspace_last_edit: None,
                                app_started_at: OffsetDateTime::UNIX_EPOCH,
                                files: &state.files,
                                source: Source::Edits,
                                reviewers: &[],
                                review: ReviewState::Idle,
                                owner: ShaderOwner::None,
                                mode,
                                checks_enabled: true,
                                current: mode == CardMode::Full,
                                busy: false,
                                checks_loading: false,
                                running_checks: &[],
                                local_check_name: None,
                                run_all: false,
                                local_check_error: None,
                                can_ask_agent: true,
                                triggered_by: None,
                            },
                        );
                    },
                    state,
                );
            h.run_steps(2);
            h
        };
        let drawn = |h: &egui_kittest::Harness<'static, FitState>| -> f32 {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        let no_media = MediaCache::default();
        let check = |h: &mut egui_kittest::Harness<'static, FitState>,
                     data: &TurnResultData,
                     files: &[FileChange],
                     mode: CardMode| {
            let closed = drawn(h);
            let est = row_estimate(data, files.len(), false, false, mode, &no_media);
            assert!(
                (closed - est).abs() < 0.5,
                "{mode:?} closed drawn {closed} vs estimate {est}"
            );
            let expand = if mode == CardMode::PictureOnly {
                crate::i18n::EN.chat.result_show_files
            } else {
                crate::i18n::EN.chat.result_show_checks_files
            };
            h.get_by_label(expand).click();
            h.run_steps(2);
            let open = drawn(h);
            let est = row_estimate(data, files.len(), true, false, mode, &no_media);
            assert!(
                (open - est).abs() < 0.5,
                "{mode:?} open drawn {open} vs estimate {est}"
            );
        };

        let mut h = make(data.clone(), files.clone(), CardMode::Full);
        check(&mut h, &data, &files, CardMode::Full);
        vessel::set_enabled(false);
        let mut h = make(data.clone(), files.clone(), CardMode::Full);
        check(&mut h, &data, &files, CardMode::Full);
        vessel::set_enabled(true);
        vessel::set_gpu_available(false);
        let mut h = make(data.clone(), files.clone(), CardMode::Full);
        check(&mut h, &data, &files, CardMode::Full);
        vessel::set_gpu_available(true);

        let empty = TurnResultData::default();
        let mut h = make(empty.clone(), files.clone(), CardMode::Full);
        check(&mut h, &empty, &files, CardMode::Full);

        let mut h = make(data.clone(), files.clone(), CardMode::Row);
        check(&mut h, &data, &files, CardMode::Row);
        let mut h = make(data.clone(), files.clone(), CardMode::PictureOnly);
        check(&mut h, &data, &files, CardMode::PictureOnly);
    }

    #[test]
    fn clicking_the_vessel_toggles_the_card() {
        let data = TurnResultData {
            checks: vec![checks_row(CheckStatus::Passed, None)],
            ..Default::default()
        };
        let files = vec![FileChange {
            path: PathBuf::from("/tmp/a.rs"),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            owner: Owner::Own,
        }];
        let state = FitState {
            data,
            files,
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([700.0, 800.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut FitState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &state.files,
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: None,
                        },
                    );
                },
                state,
            );
        h.run_steps(2);
        assert!(!changes_summary::is_expanded(&h.ctx, Uuid::nil()));
        let card = h
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => Some(rect.rect),
                _ => None,
            })
            .max_by(|a, b| a.height().total_cmp(&b.height()))
            .expect("card frame");
        let pos = egui::pos2(
            card.center().x,
            card.top() + changes_summary::CARD_ROW_HEIGHT + vessel::space() * 0.5,
        );
        h.hover_at(pos);
        h.run_steps(1);
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(2);
        assert!(
            changes_summary::is_expanded(&h.ctx, Uuid::nil()),
            "clicking the vessel toggles the card"
        );
    }

    fn loading_fixture() -> (OffsetDateTime, xade_proof::TreePrint, CheckRow) {
        let app_started_at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let started_at = app_started_at - Duration::seconds(100);
        let print = xade_proof::TreePrint {
            files: [1; 16],
            locks: [2; 16],
        };
        let row = CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: Some(started_at),
            ended_at: Some(started_at + Duration::seconds(1)),
            no_tests: false,
            was_failing: false,
            output_call: None,
            tree: Some(print),
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        };
        (app_started_at, print, row)
    }

    #[test]
    fn restored_printed_passes_show_loading_until_the_tree_print_arrives() {
        use egui_kittest::kittest::Queryable;
        let t = crate::i18n::EN.chat;
        let (app_started_at, print, row) = loading_fixture();

        let mut loading = run_card_harness_state(
            TurnResultData {
                checks: vec![row.clone()],
                ..Default::default()
            },
            true,
            false,
            Vec::new(),
            true,
            None,
            app_started_at,
        );
        assert!(loading.query_by_label(t.checks_loading).is_some());
        assert!(loading.query_by_label("1 out of date").is_none());
        loading.get_by_label(t.result_show_checks_files).click();
        loading.run_steps(2);
        assert!(
            loading.query_by_label_contains("Loading  tests").is_some(),
            "the expanded loading row says Loading"
        );
        assert!(loading.query_by_label("Run tests").is_none());
        assert!(loading.query_by_label_contains("Out of date").is_none());
        assert!(
            spinner_shapes(&loading) >= 2,
            "loading item and expanded row both spin"
        );

        let mut failed_and_loading = run_card_harness_state(
            TurnResultData {
                checks: vec![
                    run_row(CheckStatus::Failed, "build", "cargo build"),
                    row.clone(),
                ],
                ..Default::default()
            },
            true,
            false,
            Vec::new(),
            true,
            None,
            app_started_at,
        );
        failed_and_loading
            .get_by_label(t.result_show_checks_files)
            .click();
        failed_and_loading.run_steps(2);
        assert!(failed_and_loading.query_by_label("1 failed").is_some());
        assert!(failed_and_loading
            .query_by_label(t.checks_loading)
            .is_some());

        let mut no_print = row.clone();
        no_print.tree = None;
        let h = run_card_harness_state(
            TurnResultData {
                checks: vec![no_print],
                ..Default::default()
            },
            true,
            false,
            Vec::new(),
            true,
            None,
            app_started_at,
        );
        assert!(h.query_by_label("1 out of date").is_some());
        assert!(h.query_by_label(t.checks_loading).is_none());

        let matched = Some(LastEdit {
            files: None,
            locks: None,
            tree: Some((print, app_started_at)),
        });
        let h = run_card_harness_state(
            TurnResultData {
                checks: vec![row.clone()],
                ..Default::default()
            },
            true,
            false,
            Vec::new(),
            false,
            matched,
            app_started_at,
        );
        assert!(h.query_by_label("1 passed").is_some());
        assert!(h.query_by_label(t.checks_loading).is_none());

        let other = xade_proof::TreePrint {
            files: [3; 16],
            locks: [4; 16],
        };
        let h = run_card_harness_state(
            TurnResultData {
                checks: vec![row],
                ..Default::default()
            },
            true,
            false,
            Vec::new(),
            false,
            Some(LastEdit {
                files: None,
                locks: None,
                tree: Some((other, app_started_at)),
            }),
            app_started_at,
        );
        assert!(h.query_by_label("1 out of date").is_some());
        assert!(h.query_by_label(t.checks_loading).is_none());
    }

    #[test]
    fn per_check_run_button_shows_on_non_green_non_running_rows_only() {
        use egui_kittest::kittest::Queryable;
        let t = crate::i18n::EN.chat;
        let rows = vec![
            run_row(CheckStatus::Failed, "tests", "cargo test"),
            run_row(CheckStatus::Passed, "build", "cargo build"),
            run_row(CheckStatus::Running, "lint", "cargo clippy"),
            CheckRow {
                detail_is_command: false,
                ..run_row(CheckStatus::NotRun, "suite", "before release")
            },
        ];
        let mut h = run_card_harness(
            TurnResultData {
                checks: rows,
                ..Default::default()
            },
            true,
            false,
        );
        h.get_by_label(t.result_show_checks_files).click();
        h.run_steps(2);
        let run_tests = (t.checks_run_local_tip)("tests", "cargo test");
        assert!(h.query_by_label(&run_tests).is_some());
        assert!(
            h.query_by_label("Run suite").is_none(),
            "a commandless not-run row has no Play button"
        );
        assert!(
            h.query_by_label(&(t.checks_run_local_tip)("build", "cargo build"))
                .is_none(),
            "green row"
        );
        assert!(
            h.query_by_label(&(t.checks_run_local_tip)("lint", "cargo clippy"))
                .is_none(),
            "running row"
        );
        h.get_by_label(&run_tests).click();
        h.run_steps(2);
        assert_eq!(
            h.state().action,
            Some(ResultCardAction::RunLocal {
                name: "tests".to_string(),
                command: "cargo test".to_string(),
                was_failed: true,
            })
        );

        for (current, busy) in [(false, false), (true, true)] {
            let mut h = run_card_harness(
                TurnResultData {
                    checks: vec![run_row(CheckStatus::Failed, "tests", "cargo test")],
                    ..Default::default()
                },
                current,
                busy,
            );
            h.get_by_label(t.result_show_checks_files).click();
            h.run_steps(2);
            assert!(
                h.query_by_label("Run tests").is_none(),
                "current={current} busy={busy}"
            );
        }

        let mut standalone = egui_kittest::Harness::builder()
            .with_size([760.0, 400.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, _: &mut ()| {
                    checks::show_rows_with_cut(
                        ui,
                        &[run_row(CheckStatus::Failed, "tests", "cargo test")],
                        0,
                        None,
                        OffsetDateTime::UNIX_EPOCH,
                        None,
                        egui::Id::unique("standalone_checks"),
                    );
                },
                (),
            );
        standalone.run_steps(2);
        standalone.get_by_label("tests").click();
        standalone.run_steps(2);
        assert!(
            standalone
                .query_by_label_contains("Failed  tests")
                .is_some(),
            "the standalone checks block expanded"
        );
        assert!(
            standalone.query_by_label("Run tests").is_none(),
            "a message checks block has no Run button"
        );
    }

    fn spinner_shapes(h: &egui_kittest::Harness<'static, RunCardState>) -> usize {
        fn walk(shape: &egui::Shape, count: &mut usize) {
            match shape {
                egui::Shape::Path(path)
                    if !path.closed
                        && path.points.len() > 2
                        && path.stroke.width >= 1.4
                        && path.stroke.color
                            == egui::epaint::ColorMode::Solid(theme::indicator_active()) =>
                {
                    *count += 1;
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, count)),
                _ => {}
            }
        }
        let mut count = 0;
        for clipped in &h.output().shapes {
            walk(&clipped.shape, &mut count);
        }
        count
    }

    #[test]
    fn triggered_checks_swap_the_play_button_for_a_spinner_and_keep_the_slot() {
        use egui_kittest::kittest::{NodeT as _, Queryable};
        let t = crate::i18n::EN.chat;
        let rows = vec![
            run_row(CheckStatus::Failed, "tests", "cargo test -p xade"),
            run_row(CheckStatus::Passed, "build", "cargo build --release"),
            run_row(CheckStatus::Running, "lint", "cargo clippy"),
        ];
        let data = TurnResultData {
            checks: rows,
            ..Default::default()
        };
        let command_right = |h: &egui_kittest::Harness<'static, RunCardState>| -> f32 {
            let labels: Vec<(String, egui::Rect)> = h
                .query_all_by_role(egui::accesskit::Role::Label)
                .filter_map(|node| {
                    let text = node.accesskit_node().value()?;
                    Some((text, node.rect()))
                })
                .collect();
            labels
                .iter()
                .find(|(text, _)| text.starts_with("cargo test -p xade"))
                .unwrap_or_else(|| panic!("no command label: {labels:?}"))
                .1
                .max
                .x
        };

        let run_tests = (t.checks_run_local_tip)("tests", "cargo test -p xade");
        let mut idle = run_card_harness(data.clone(), true, false);
        idle.get_by_label(t.result_show_checks_files).click();
        idle.run_steps(2);
        assert!(idle.query_by_label(&run_tests).is_some());
        assert_eq!(
            spinner_shapes(&idle),
            2,
            "the closed running count ring and the Running row's left spinner"
        );
        let idle_right = command_right(&idle);

        let mut running = run_card_harness_with_checks(
            data.clone(),
            true,
            false,
            vec!["tests".into(), "build".into(), "lint".into()],
        );
        running.get_by_label(t.result_show_checks_files).click();
        running.run_steps(2);
        assert!(
            running.query_by_label(&run_tests).is_none(),
            "the triggered row's Run button becomes a spinner"
        );
        assert!(
            running.query_by_label("Fix failed").is_none(),
            "Fix failed hides while triggered checks run"
        );
        assert_eq!(
            running.query_all_by_label("Running").count(),
            1,
            "the per-check spinner carries its accessible label"
        );
        assert_eq!(
            spinner_shapes(&running),
            3,
            "tests adds one right spinner to the closed ring and the Running row's left spinner"
        );
        let running_right = command_right(&running);
        assert!(
            (running_right - idle_right).abs() < 1.0,
            "the command keeps its right edge from the play button to the spinner: idle {idle_right} vs running {running_right}"
        );

        let mut only_running =
            run_card_harness_with_checks(data.clone(), true, false, vec!["lint".into()]);
        only_running
            .get_by_label(t.result_show_checks_files)
            .click();
        only_running.run_steps(2);
        assert_eq!(
            spinner_shapes(&only_running),
            2,
            "a Running row named in the list keeps its one left spinner and add no right one"
        );
        assert!(only_running.query_by_label("Running").is_none());
        assert!(only_running.query_by_label(&run_tests).is_none());

        let passed = TurnResultData {
            checks: vec![run_row(
                CheckStatus::Passed,
                "build",
                "cargo build --release",
            )],
            ..Default::default()
        };
        let mut green = run_card_harness_with_checks(passed, true, false, vec!["build".into()]);
        green.get_by_label(t.result_show_checks_files).click();
        green.run_steps(2);
        assert_eq!(spinner_shapes(&green), 0, "a Passed row never spins");

        let older_data = TurnResultData {
            checks: vec![run_row(CheckStatus::Failed, "tests", "cargo test -p xade")],
            ..Default::default()
        };
        let mut older =
            run_card_harness_with_checks(older_data, false, false, vec!["tests".into()]);
        older.get_by_label(t.result_show_checks_files).click();
        older.run_steps(2);
        assert_eq!(
            spinner_shapes(&older),
            0,
            "older cards get no triggered spinner"
        );
        assert!(older.query_by_label("Running").is_none());
    }

    #[test]
    fn play_is_hidden_for_an_unknown_folder_but_not_a_missing_known_one() {
        use egui_kittest::kittest::Queryable;
        let t = crate::i18n::EN.chat;
        let tip = (t.checks_run_local_tip)("tests", "cargo test");
        let harness = |dir: Option<xade_proof::CheckDir>| {
            let mut row = run_row(CheckStatus::Failed, "tests", "cargo test");
            row.dir = dir;
            let mut h = run_card_harness(
                TurnResultData {
                    checks: vec![row],
                    ..Default::default()
                },
                true,
                false,
            );
            h.get_by_label(t.result_show_checks_files).click();
            h.run_steps(2);
            h
        };
        let unknown = harness(Some(xade_proof::CheckDir::Unknown));
        assert!(
            unknown.query_by_label(&tip).is_none(),
            "Play is hidden for an unknown folder"
        );
        let missing = harness(Some(xade_proof::CheckDir::Known(PathBuf::from(
            "/no/such/folder",
        ))));
        assert!(
            missing.query_by_label(&tip).is_some(),
            "a known missing folder is not disabled up front"
        );
    }

    #[test]
    fn per_check_run_button_keeps_command_chips_aligned() {
        use egui_kittest::kittest::{NodeT as _, Queryable};
        let rows = vec![
            run_row(CheckStatus::Failed, "tests", "cargo test -p xade"),
            run_row(CheckStatus::Passed, "build", "cargo build --release"),
            CheckRow {
                detail_is_command: false,
                ..run_row(CheckStatus::OutOfDate, "suite", "left for later")
            },
        ];
        let mut h = run_card_harness(
            TurnResultData {
                checks: rows,
                ..Default::default()
            },
            true,
            false,
        );
        h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
            .click();
        h.run_steps(2);
        let labels: Vec<(String, egui::Rect)> = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .filter_map(|node| {
                let text = node.accesskit_node().value()?;
                Some((text, node.rect()))
            })
            .collect();
        let mut rights = Vec::new();
        for command in [
            "cargo test -p xade",
            "cargo build --release",
            "left for later",
        ] {
            let (_, rect) = labels
                .iter()
                .find(|(text, _)| text.starts_with(command))
                .unwrap_or_else(|| panic!("no label for {command}: {labels:?}"));
            rights.push(rect.max.x);
        }
        let first = rights[0];
        assert!(
            rights.iter().all(|right| (right - first).abs() < 1.0),
            "commands with and without a Run button share a right edge: {rights:?}"
        );
        let run = h
            .get_by_label(&(crate::i18n::EN.chat.checks_run_local_tip)(
                "tests",
                "cargo test -p xade",
            ))
            .rect();
        assert!(
            run.left() >= first,
            "the Run button sits after the command: {run:?} {first}"
        );
        let shape_max = h
            .output()
            .shapes
            .iter()
            .map(|shape| shape.shape.visual_bounding_rect().max.x)
            .fold(0.0_f32, f32::max);
        assert!(
            shape_max <= 760.5,
            "content runs past the width: {shape_max}"
        );
    }

    #[test]
    fn later_no_file_reruns_turn_the_current_cards_rows_green_or_red() {
        use egui_kittest::kittest::Queryable;
        let t = crate::i18n::EN.chat;
        let failed = shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", true)],
            Some("fail | tests | Tests | cargo test"),
        );
        let passed = shell_turn(
            &[("cargo test", "test result: ok. 2 passed; 0 failed", false)],
            Some("pass | tests | Tests | cargo test"),
        );

        let mut cache = ResultCardCache::default();
        let green = cache
            .get_with_later(
                &failed,
                &passed,
                &[],
                Path::new("/tmp"),
                ProviderId::Claude,
                &HashSet::new(),
                None,
            )
            .clone();
        assert_eq!(row_named(&green, "tests").status, CheckStatus::Passed);
        assert!(row_named(&green, "tests").was_failing);
        let mut h = run_card_harness(green, true, false);
        assert!(h.query_by_label("1 passed").is_some());
        h.get_by_label(t.result_show_checks_files).click();
        h.run_steps(2);
        assert!(
            h.query_by_label_contains("Passed  was failing  tests")
                .is_some(),
            "the rerun turned the row green and kept the was-failing note"
        );
        assert!(
            h.query_by_label("Run tests").is_none(),
            "a green row has no Run button"
        );

        let mut cache = ResultCardCache::default();
        let red = cache
            .get_with_later(
                &passed,
                &failed,
                &[],
                Path::new("/tmp"),
                ProviderId::Claude,
                &HashSet::new(),
                None,
            )
            .clone();
        assert_eq!(row_named(&red, "tests").status, CheckStatus::Failed);
        let mut h = run_card_harness(red, true, false);
        assert!(h.query_by_label("1 failed").is_some());
        h.get_by_label(t.result_show_checks_files).click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("Failed  tests").is_some());
        assert!(
            h.query_by_label(&(t.checks_run_local_tip)("tests", "cargo test"))
                .is_some(),
            "a red row keeps its Run button"
        );

        let base = extract(
            &passed,
            Path::new("/tmp"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        let mut cache = ResultCardCache::default();
        assert_eq!(
            cache
                .get_with_later(
                    &passed,
                    &[],
                    &[],
                    Path::new("/tmp"),
                    ProviderId::Claude,
                    &HashSet::new(),
                    None
                )
                .checks,
            base.checks
        );
    }

    #[test]
    fn cached_cards_follow_shell_proxy_status_both_ways() {
        let turn = vec![
            msg(Role::User, "run tests", None, None),
            msg(Role::Assistant, "done", None, None),
        ];
        let mut cache = ResultCardCache::default();
        let status = |cache: &mut ResultCardCache| {
            cache
                .get(
                    &turn,
                    &mut xade_proof::CheckState::default(),
                    Path::new("/tmp"),
                    ProviderId::Claude,
                    &HashSet::new(),
                    None,
                )
                .shell_proxy_inactive
        };
        assert_eq!(status(&mut cache), None);
        let reason = ShellProxyInactiveReason::UnsupportedProvider;
        cache.set_shell_proxy_inactive(Some(reason));
        assert_eq!(status(&mut cache), Some(reason));
        cache.set_shell_proxy_inactive(None);
        assert_eq!(status(&mut cache), None);
    }

    struct ErrorCardState {
        data: TurnResultData,
        error: Option<crate::app::local_check::LocalCheckError>,
        can_ask_agent: bool,
        media: MediaCache,
        action: Option<ResultCardAction>,
    }

    fn error_card_harness(
        error: Option<crate::app::local_check::LocalCheckError>,
        can_ask_agent: bool,
        failed: bool,
    ) -> egui_kittest::Harness<'static, ErrorCardState> {
        let checks = if failed {
            vec![run_row(CheckStatus::Failed, "tests", "cargo test")]
        } else {
            vec![run_row(CheckStatus::Passed, "tests", "cargo test")]
        };
        let state = ErrorCardState {
            data: TurnResultData {
                checks,
                ..Default::default()
            },
            error,
            can_ask_agent,
            media: MediaCache::default(),
            action: None,
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([760.0, 600.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut ErrorCardState| {
                    let out = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &[],
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: state.error.as_ref(),
                            can_ask_agent: state.can_ask_agent,
                            triggered_by: None,
                        },
                    );
                    if let Some(action) = out.action {
                        state.action = Some(action);
                    }
                },
                state,
            );
        h.run_steps(5);
        h
    }

    #[test]
    fn local_check_error_card_shows_the_error_and_ask_agent_gated() {
        use egui_kittest::kittest::Queryable;
        let prompt = "Run this check:\n- tests: `cargo test`\n\nRun only this check, do not change any files, and report the result.";
        let with_prompt = crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests: nope".into(),
            prompt: Some(prompt.into()),
        };
        let mut h = error_card_harness(Some(with_prompt.clone()), true, true);
        assert!(h.query_by_label("Could not run tests: nope").is_some());
        assert!(h.query_by_label("Ask agent to run it").is_some());
        assert!(h.query_by_label("Fix failed").is_some());
        h.get_by_label("Ask agent to run it").click();
        h.run_steps(2);
        assert_eq!(
            h.state().action,
            Some(ResultCardAction::AskAgent {
                prompt: prompt.into(),
                name: "tests".into(),
            })
        );

        let no_prompt = crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Working folder not found: /nope".into(),
            prompt: None,
        };
        let h = error_card_harness(Some(no_prompt), true, true);
        assert!(h
            .query_by_label("Working folder not found: /nope")
            .is_some());
        assert!(h.query_by_label("Ask agent to run it").is_none());
        assert!(h.query_by_label("Fix failed").is_some());

        let h = error_card_harness(Some(with_prompt), false, true);
        assert!(h.query_by_label("Could not run tests: nope").is_some());
        assert!(h.query_by_label("Ask agent to run it").is_none());
        assert!(
            h.query_by_label("Fix failed").is_none(),
            "both actions need the idle no-checks-running state"
        );
    }

    #[test]
    fn row_estimate_includes_one_and_two_line_local_check_errors() {
        let one = crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests (exit code 127)".into(),
            prompt: Some("Run this check".into()),
        };
        let two = crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests: ".to_string() + &"missing command detail ".repeat(20),
            prompt: Some("Run this check".into()),
        };
        let drawn = |h: &egui_kittest::Harness<'static, ErrorCardState>| -> f32 {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        let mut heights = Vec::new();
        for error in [one, two] {
            let h = error_card_harness(Some(error.clone()), true, false);
            let est = row_estimate_with_error(
                Some(&h.ctx),
                &h.state().data,
                0,
                true,
                false,
                CardMode::Full,
                &h.state().media,
                Some(&error),
                true,
                false,
                760.0,
            );
            let height = drawn(&h);
            assert!(
                (height - est).abs() < 0.5,
                "drawn {height} vs estimate {est}"
            );
            heights.push(height);
        }
        assert!(
            heights[1] > heights[0] + 8.0,
            "a two-line error is taller: {heights:?}"
        );
    }

    struct FooterState {
        data: TurnResultData,
        files: Vec<FileChange>,
        error: Option<crate::app::local_check::LocalCheckError>,
        model: &'static str,
        created_at: OffsetDateTime,
        media: MediaCache,
    }

    fn footer_harness(
        data: TurnResultData,
        files: Vec<FileChange>,
        error: Option<crate::app::local_check::LocalCheckError>,
        model: &'static str,
        width: f32,
    ) -> egui_kittest::Harness<'static, FooterState> {
        use egui_kittest::kittest::Queryable;
        let state = FooterState {
            data,
            files,
            error,
            model,
            created_at: OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000),
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([width, 800.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut FooterState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &state.files,
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: state.error.as_ref(),
                            can_ask_agent: true,
                            triggered_by: Some((ProviderId::Claude, state.model, state.created_at)),
                        },
                    );
                },
                state,
            );
        h.run_steps(5);
        if !changes_summary::is_expanded(&h.ctx, Uuid::nil()) {
            h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                .click();
            h.run_steps(5);
        }
        h
    }

    fn local_row(status: CheckStatus, name: &str, detail: &str, ended: OffsetDateTime) -> CheckRow {
        CheckRow {
            status,
            name: name.into(),
            description: String::new(),
            detail: detail.into(),
            detail_is_command: true,
            started_at: Some(ended - Duration::seconds(2)),
            ended_at: Some(ended),
            no_tests: false,
            was_failing: false,
            output_call: Some(format!("local:{name}")),
            tree: None,
            dir: None,
            foreign: false,
            foreign_edited_after: false,
            wrong_checkout: None,
            branch: None,
        }
    }

    struct UpdatedFooterState {
        data: TurnResultData,
        media: MediaCache,
        triggered_by: Option<(ProviderId, &'static str, OffsetDateTime)>,
    }

    fn updated_footer_harness(
        data: TurnResultData,
        triggered_by: Option<(ProviderId, &'static str, OffsetDateTime)>,
        width: f32,
    ) -> egui_kittest::Harness<'static, UpdatedFooterState> {
        use egui_kittest::kittest::Queryable;
        let state = UpdatedFooterState {
            data,
            media: MediaCache::default(),
            triggered_by,
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([width, 800.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                |ui, state: &mut UpdatedFooterState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &[],
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: state.triggered_by,
                        },
                    );
                },
                state,
            );
        h.run_steps(5);
        if !changes_summary::is_expanded(&h.ctx, Uuid::nil()) {
            h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                .click();
            h.run_steps(5);
        }
        h
    }

    fn updated_drawn_height(h: &egui_kittest::Harness<'static, UpdatedFooterState>) -> f32 {
        h.output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                    Some(rect.rect.height())
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max)
    }

    #[test]
    fn row_estimate_includes_the_triggered_by_footer() {
        use egui_kittest::kittest::Queryable;
        let data = TurnResultData {
            checks: vec![run_row(CheckStatus::Passed, "tests", "cargo test")],
            ..Default::default()
        };
        let file = FileChange {
            path: PathBuf::from("/tmp/a.rs"),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            owner: Owner::Own,
        };
        let error = crate::app::local_check::LocalCheckError {
            name: "tests".into(),
            message: "Could not run tests: nope".into(),
            prompt: Some("Run this check".into()),
        };
        let cases = [
            ("checks only", Vec::new(), None, "opus-4", 760.0),
            (
                "checks with files",
                vec![file.clone()],
                None,
                "opus-4",
                760.0,
            ),
            (
                "checks with files and error",
                vec![file.clone()],
                Some(error),
                "opus-4",
                760.0,
            ),
            (
                "narrow card with a long model id",
                vec![file],
                None,
                "claude-sonnet-4-5-20250929-thinking-high",
                320.0,
            ),
        ];
        let drawn = |h: &egui_kittest::Harness<'static, FooterState>| -> f32 {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        for (name, files, error, model, width) in cases {
            let h = footer_harness(data.clone(), files.clone(), error.clone(), model, width);
            assert!(h
                .query_by_label(&(crate::i18n::EN.chat.checks_triggered_by_tip)(
                    "Claude", model
                ))
                .is_some());
            let created_at = h.state().created_at;
            let (_, _, date_time) =
                crate::chat::conversation::time_labels(created_at, &chrono::Local).unwrap();
            assert!(h.query_all_by_label(&date_time).next().is_some());
            let footer_rect = h.get_by_label(&date_time).rect();
            let lines: Vec<[egui::Pos2; 2]> = h
                .output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == divider_color() =>
                    {
                        Some(*points)
                    }
                    _ => None,
                })
                .collect();
            let expected_dividers = 1 + usize::from(!files.is_empty()) + 1;
            assert_eq!(
                lines.len(),
                expected_dividers,
                "{name}: under-row, checks/files and footer dividers"
            );
            let footer_line = lines.last().expect("footer divider");
            assert!(
                (footer_rect.top() - footer_line[0].y - CHECKS_FILES_DIVIDER / 2.0).abs() < 0.5,
                "{name}: footer divider sits right above the footer row without extra gap"
            );
            assert!(footer_line[0].y < footer_rect.top());
            let mut clock_shape = None;
            let mut label_shape = None;
            for clipped in &h.output().shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    let drawn = text.galley.text();
                    if drawn == date_time {
                        clock_shape = Some((clipped.clip_rect, text));
                    } else if drawn == (crate::i18n::EN.chat.checks_triggered_by)(model) {
                        label_shape = Some((clipped.clip_rect, text));
                    }
                }
            }
            let (clock_clip, clock_text) = clock_shape.expect("the footer date is drawn");
            let clock_rect = egui::Rect::from_min_size(clock_text.pos, clock_text.galley.size());
            assert!(
                clock_clip.contains_rect(clock_rect),
                "{name}: the clock is cut off: {clock_rect:?} outside {clock_clip:?}"
            );
            assert!(
                clock_rect.max.x <= width + 0.5,
                "{name}: the clock runs past the card: {clock_rect:?} in {width}"
            );
            let (label_clip, label_text) = label_shape.expect("the model label is drawn");
            let label_rect = egui::Rect::from_min_size(label_text.pos, label_text.galley.size());
            assert!(
                label_rect.max.x <= clock_rect.min.x - 1.0,
                "{name}: the label {label_rect:?} overlaps the clock {clock_rect:?}"
            );
            assert!(
                label_clip.contains_rect(label_rect),
                "{name}: the label runs outside its clip"
            );
            if width < 400.0 {
                assert!(
                    label_text.galley.elided,
                    "{name}: the narrow label should truncate its long model id"
                );
            }
            let est = row_estimate_with_error(
                Some(&h.ctx),
                &data,
                files.len(),
                true,
                false,
                CardMode::Full,
                &h.state().media,
                error.as_ref(),
                true,
                true,
                width,
            );
            let height = drawn(&h);
            assert!(
                (height - est).abs() < 0.5,
                "{name}: drawn {height} vs estimate {est}"
            );
        }
    }

    #[test]
    fn row_estimate_matches_inline_fix_and_error_actions() {
        use egui_kittest::kittest::Queryable;
        let row = |status, name: &str| run_row(status, name, "cargo test");
        let error = |name: &str, prompt: bool| crate::app::local_check::LocalCheckError {
            name: name.into(),
            message: format!("Could not run {name}: nope"),
            prompt: prompt.then(|| format!("Run {name}")),
        };
        let file = FileChange {
            path: PathBuf::from("/tmp/a.rs"),
            added: 1,
            removed: 0,
            calls: Vec::new(),
            owner: Owner::Own,
        };
        type InlineCase = (
            &'static str,
            Vec<CheckRow>,
            Vec<FileChange>,
            Option<crate::app::local_check::LocalCheckError>,
            f32,
        );
        let cases: Vec<InlineCase> = vec![
            (
                "failed and passed with error on the failed row",
                vec![
                    row(CheckStatus::Failed, "unit"),
                    row(CheckStatus::Passed, "style"),
                ],
                vec![],
                Some(error("unit", true)),
                760.0,
            ),
            (
                "failed and passed with error on the passed row",
                vec![
                    row(CheckStatus::Failed, "unit"),
                    row(CheckStatus::Passed, "style"),
                ],
                vec![file.clone()],
                Some(error("style", true)),
                760.0,
            ),
            (
                "failed and passed with fallback both-button error and files",
                vec![
                    row(CheckStatus::Failed, "unit"),
                    row(CheckStatus::Passed, "style"),
                ],
                vec![file.clone()],
                Some(error("missing", true)),
                760.0,
            ),
            (
                "failed and passed with fallback Fix-only error and files",
                vec![
                    row(CheckStatus::Failed, "unit"),
                    row(CheckStatus::Passed, "style"),
                ],
                vec![file.clone()],
                Some(error("missing", false)),
                760.0,
            ),
            (
                "two failures and a pass with error on second failure",
                vec![
                    row(CheckStatus::Failed, "unit"),
                    row(CheckStatus::Failed, "e2e"),
                    row(CheckStatus::Passed, "style"),
                ],
                vec![],
                Some(error("e2e", true)),
                760.0,
            ),
            (
                "failed and passed without error (Fix only)",
                vec![
                    row(CheckStatus::Failed, "unit"),
                    row(CheckStatus::Passed, "style"),
                ],
                vec![file.clone()],
                None,
                760.0,
            ),
            (
                "passed with error (Ask only)",
                vec![row(CheckStatus::Passed, "style")],
                vec![],
                Some(error("style", true)),
                760.0,
            ),
            (
                "passed without error (neither)",
                vec![row(CheckStatus::Passed, "style")],
                vec![],
                None,
                760.0,
            ),
            (
                "narrow card with failed and passed rows, error and files",
                vec![
                    row(CheckStatus::Failed, "unit"),
                    row(CheckStatus::Passed, "style"),
                ],
                vec![file],
                Some(error("unit", true)),
                320.0,
            ),
        ];
        let drawn = |h: &egui_kittest::Harness<'static, FooterState>| -> f32 {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        for (name, checks, files, error, width) in cases {
            let has_failed = checks.iter().any(|row| row.status == CheckStatus::Failed);
            let has_prompt = error.as_ref().is_some_and(|error| error.prompt.is_some());
            let data = TurnResultData {
                checks,
                ..Default::default()
            };
            let h = footer_harness(data.clone(), files.clone(), error.clone(), "opus-4", width);
            assert_eq!(
                h.query_by_label(crate::i18n::EN.chat.checks_fix_failed)
                    .is_some(),
                has_failed,
                "{name}: Fix failed"
            );
            assert_eq!(
                h.query_by_label(crate::i18n::EN.chat.checks_ask_agent)
                    .is_some(),
                has_prompt,
                "{name}: Ask agent to run it"
            );
            if let (Some(ask), Some(fix)) = (
                h.query_by_label(crate::i18n::EN.chat.checks_ask_agent),
                h.query_by_label(crate::i18n::EN.chat.checks_fix_failed),
            ) {
                let ask = ask.rect();
                let fix = fix.rect();
                assert!(
                    (ask.center().y - fix.center().y).abs() < 0.5,
                    "{name}: both buttons share one row"
                );
                assert!(ask.right() <= fix.left(), "{name}: Ask is left of Fix");
                assert!(
                    (fix.left() - ask.right() - 6.0).abs() < 0.5,
                    "{name}: 6 px gap between buttons"
                );
                assert!(
                    fix.right() <= width + 0.5,
                    "{name}: both buttons fit in {width}: {ask:?} {fix:?}"
                );
            }
            let est = row_estimate_with_error(
                Some(&h.ctx),
                &data,
                files.len(),
                true,
                false,
                CardMode::Full,
                &h.state().media,
                error.as_ref(),
                true,
                true,
                width,
            );
            let height = drawn(&h);
            assert!(
                (height - est).abs() < 0.5,
                "{name}: drawn {height} vs estimate {est}"
            );
        }
    }

    #[test]
    fn last_updated_shows_the_later_play_time_under_triggered_by() {
        use egui_kittest::kittest::Queryable;
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let first = base + Duration::seconds(100);
        let later = first + Duration::seconds(7_200);
        let triggered = (ProviderId::Claude, "opus-4", base + Duration::seconds(20));
        let data = TurnResultData {
            checks: vec![
                local_row(CheckStatus::Failed, "tests", "cargo test", first),
                local_row(CheckStatus::Passed, "lint", "cargo fmt --check", later),
            ],
            ..Default::default()
        };
        assert_eq!(data.last_updated(), Some(later));
        let mut h = updated_footer_harness(data.clone(), Some(triggered), 760.0);
        let (_, _, trigger_date) =
            crate::chat::conversation::time_labels(triggered.2, &chrono::Local).unwrap();
        let (_, full, later_date) =
            crate::chat::conversation::time_labels(later, &chrono::Local).unwrap();
        let (_, _, first_date) =
            crate::chat::conversation::time_labels(first, &chrono::Local).unwrap();
        let updated_label = (crate::i18n::EN.chat.checks_last_updated)(&later_date);
        assert!(h
            .query_by_label(&(crate::i18n::EN.chat.checks_triggered_by_tip)(
                "Claude", "opus-4"
            ))
            .is_some());
        assert!(h.query_by_label(&updated_label).is_some());
        assert!(h.query_by_label(&first_date).is_none(), "older run hidden");
        let trigger_rect = h.get_by_label(&trigger_date).rect();
        let updated_rect = h.get_by_label(&updated_label).rect();
        assert!(
            updated_rect.min.y >= trigger_rect.max.y - 0.5,
            "last updated sits below the triggered date"
        );
        assert!(
            (updated_rect.max.x - trigger_rect.max.x).abs() < 0.5,
            "last updated is right-aligned under the date"
        );
        h.hover_at(updated_rect.center());
        h.run_steps(45);
        fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_text(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &h.output().shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        assert!(
            texts.iter().any(|text| text.contains(&full)),
            "last updated shows the full date on hover: {texts:?}"
        );
        let est = row_estimate_with_error(
            Some(&h.ctx),
            &data,
            0,
            true,
            false,
            CardMode::Full,
            &h.state().media,
            None,
            true,
            true,
            760.0,
        );
        let drawn = updated_drawn_height(&h);
        assert!(
            (drawn - est).abs() < 0.5,
            "both lines drawn {drawn} vs estimate {est}"
        );
    }

    #[test]
    fn last_updated_stands_alone_after_skipped_checks_and_at_320px() {
        use egui_kittest::kittest::Queryable;
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let later = base + Duration::seconds(120);
        let (_, _, date) = crate::chat::conversation::time_labels(later, &chrono::Local).unwrap();
        let updated_label = (crate::i18n::EN.chat.checks_last_updated)(&date);
        let triggered = (ProviderId::Claude, "opus-4", base + Duration::seconds(20));
        let triggered_label = (crate::i18n::EN.chat.checks_triggered_by_tip)("Claude", "opus-4");
        let cases = [
            (
                "no play result",
                vec![run_row(CheckStatus::Passed, "tests", "cargo test")],
                Some(triggered),
                760.0,
                false,
            ),
            (
                "only the last updated line",
                vec![local_row(CheckStatus::Passed, "tests", "cargo test", later)],
                None,
                760.0,
                true,
            ),
            (
                "skipped turn then local play",
                vec![local_row(CheckStatus::NotRun, "tests", "cargo test", later)],
                None,
                760.0,
                true,
            ),
            (
                "both lines at 320 px",
                vec![local_row(CheckStatus::Passed, "tests", "cargo test", later)],
                Some(triggered),
                320.0,
                true,
            ),
        ];
        for (name, checks, triggered, width, has_updated) in cases {
            let data = TurnResultData {
                checks,
                ..Default::default()
            };
            let h = updated_footer_harness(data.clone(), triggered, width);
            assert_eq!(
                h.query_by_label(&updated_label).is_some(),
                has_updated,
                "{name}: Last updated line"
            );
            assert_eq!(
                h.query_by_label(&triggered_label).is_some(),
                triggered.is_some(),
                "{name}: Triggered by line"
            );
            if has_updated {
                let rect = h.get_by_label(&updated_label).rect();
                assert!(
                    rect.max.x <= width + 0.5,
                    "{name}: last updated fits in {width}: {rect:?}"
                );
            }
            let est = row_estimate_with_error(
                Some(&h.ctx),
                &data,
                0,
                true,
                false,
                CardMode::Full,
                &h.state().media,
                None,
                true,
                triggered.is_some(),
                width,
            );
            let drawn = updated_drawn_height(&h);
            assert!(
                (drawn - est).abs() < 0.5,
                "{name}: drawn {drawn} vs estimate {est}"
            );
        }
    }

    #[test]
    fn a_local_rerun_that_proves_nothing_keeps_last_updated_empty() {
        let failed = shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", true)],
            Some("fail | tests | Tests | cargo test"),
        );
        let ended = failed.last().unwrap().created_at;
        let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        let run = xade_core::LocalCheckRun {
            id: "zero".into(),
            session_id: xade_core::SessionId::new(),
            command: "cargo test".into(),
            exit_code: Some(0),
            output: zero.into(),
            started_at: ended + Duration::seconds(10),
            ended_at: ended + Duration::seconds(11),
            tree_print: None,
            output_cut: false,
            branch: None,
        };
        let mut cache = ResultCardCache::default();
        let merged = cache
            .get_with_later(
                &failed,
                &[],
                std::slice::from_ref(&run),
                Path::new("/tmp"),
                ProviderId::Claude,
                &HashSet::new(),
                None,
            )
            .clone();
        assert_eq!(row_named(&merged, "tests").status, CheckStatus::Failed);
        assert_eq!(merged.last_updated(), None);
    }

    #[test]
    fn clicking_an_inline_action_keeps_the_card_height_in_the_click_frame() {
        use egui_kittest::kittest::Queryable;
        struct ClickState {
            data: TurnResultData,
            error: Option<crate::app::local_check::LocalCheckError>,
            media: MediaCache,
            action: Option<ResultCardAction>,
        }
        let error = crate::app::local_check::LocalCheckError {
            name: "unit".into(),
            message: "Could not run unit: boom".into(),
            prompt: Some("Run unit".into()),
        };
        let harness =
            |checks: Vec<CheckRow>, error: Option<crate::app::local_check::LocalCheckError>| {
                let state = ClickState {
                    data: TurnResultData {
                        checks,
                        ..Default::default()
                    },
                    error,
                    media: MediaCache::default(),
                    action: None,
                };
                let mut h = egui_kittest::Harness::builder()
                    .with_size([760.0, 800.0])
                    .with_context_setup(theme::apply)
                    .build_ui_state(
                        |ui, state: &mut ClickState| {
                            let out = show(
                                ui,
                                &state.media,
                                CardView {
                                    id: Uuid::nil(),
                                    data: &state.data,
                                    cwd: Path::new("/tmp"),
                                    workspace_last_edit: None,
                                    app_started_at: OffsetDateTime::UNIX_EPOCH,
                                    files: &[],
                                    source: Source::Edits,
                                    reviewers: &[],
                                    review: ReviewState::Idle,
                                    owner: ShaderOwner::None,
                                    mode: CardMode::Full,
                                    checks_enabled: true,
                                    current: true,
                                    busy: false,
                                    checks_loading: false,
                                    running_checks: &[],
                                    local_check_name: None,
                                    run_all: false,
                                    local_check_error: state.error.as_ref(),
                                    can_ask_agent: true,
                                    triggered_by: Some((
                                        ProviderId::Claude,
                                        "opus-4",
                                        OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_040),
                                    )),
                                },
                            );
                            if let Some(action) = out.action {
                                state.action = Some(action);
                            }
                        },
                        state,
                    );
                h.run_steps(2);
                let t = &crate::i18n::EN.chat;
                if h.query_by_label(t.result_show_checks_files).is_some() {
                    h.get_by_label(t.result_show_checks_files).click();
                    h.run_steps(2);
                }
                h
            };
        let drawn = |h: &egui_kittest::Harness<'static, ClickState>| -> f32 {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                        Some(rect.rect.height())
                    }
                    _ => None,
                })
                .fold(0.0_f32, f32::max)
        };
        let cases = [
            (
                "Play",
                vec![
                    run_row(CheckStatus::Failed, "unit", "cargo test"),
                    run_row(CheckStatus::Passed, "lint", "cargo fmt --check"),
                ],
                None,
                (crate::i18n::EN.chat.checks_run_local_tip)("unit", "cargo test"),
                "run_local",
            ),
            (
                "Ask agent to run it",
                vec![
                    run_row(CheckStatus::Failed, "unit", "cargo test"),
                    run_row(CheckStatus::Passed, "lint", "cargo fmt --check"),
                ],
                Some(error.clone()),
                crate::i18n::EN.chat.checks_ask_agent.to_string(),
                "ask_agent",
            ),
            (
                "Fix failed",
                vec![
                    run_row(CheckStatus::Failed, "unit", "cargo test"),
                    run_row(CheckStatus::Failed, "e2e", "cargo test"),
                    run_row(CheckStatus::Passed, "lint", "cargo fmt --check"),
                ],
                None,
                crate::i18n::EN.chat.checks_fix_failed.to_string(),
                "fix_failed",
            ),
        ];
        for (name, checks, error, label, action) in cases {
            let mut h = harness(checks, error);
            let before = drawn(&h);
            h.get_by_label(&label).click();
            h.run_steps(1);
            assert_eq!(drawn(&h), before, "{name}: click frame height");
            assert!(h.state().action.is_some(), "{name}: the click was handled");
            let handled = match h.state().action.as_ref() {
                Some(ResultCardAction::RunLocal { .. }) => "run_local",
                Some(ResultCardAction::AskAgent { .. }) => "ask_agent",
                Some(ResultCardAction::FixFailed { .. }) => "fix_failed",
                other => panic!("{name}: unexpected action {other:?}"),
            };
            assert_eq!(handled, action, "{name}");
            h.run_steps(1);
            assert_eq!(drawn(&h), before, "{name}: settled height");
        }
    }

    #[test]
    fn failed_wrong_checkout_row_stays_red_and_keeps_fix_and_folder_note() {
        use egui_kittest::kittest::Queryable;
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
        let mut failed = checks_row(CheckStatus::Failed, None);
        failed.dir = Some(xade_proof::CheckDir::Known(PathBuf::from("/w")));
        failed.wrong_checkout = Some(PathBuf::from("/w/wt"));
        assert_eq!(
            card_vessel_state(std::slice::from_ref(&failed), None, base, false, &[]),
            vessel::VesselTargets {
                green_end: 0.0,
                fill_end: 1.0,
            },
            "the failed row still fills red"
        );
        let t = crate::i18n::EN.chat;
        let items = closed_items(
            &[failed.clone()],
            &[CheckStatus::Failed],
            false,
            base,
            Some(Path::new("/w")),
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].status, CheckStatus::Failed);
        assert_eq!(items[0].label, (t.checks_count_failed)(1));
        assert!(
            items[0]
                .tooltip
                .contains(&(t.checks_wrong_checkout)("wt", "w")),
            "{}",
            items[0].tooltip
        );
        let h = footer_harness(
            TurnResultData {
                checks: vec![failed],
                ..Default::default()
            },
            vec![],
            None,
            "opus-4",
            760.0,
        );
        assert!(
            h.query_by_label(t.checks_fix_failed).is_some(),
            "Fix failed stays available for the failed row"
        );
    }

    #[test]
    fn result_card_cache_recomputes_turns_after_upstream_state_changes() {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
        let mut enter_call = msg(
            Role::ToolCall,
            "",
            Some(("EnterWorktree", "w1")),
            Some(r#"{"name":"wt"}"#),
        );
        enter_call.created_at = base;
        let mut enter_res = msg(
            Role::ToolResult,
            "ok",
            Some(("EnterWorktree", "w1")),
            Some(r#"{"worktreePath":"/other/wt"}"#),
        );
        enter_res.created_at = base + Duration::seconds(1);
        let t1 = vec![
            msg(Role::User, "run", None, None),
            enter_call.clone(),
            enter_res.clone(),
            msg(Role::Assistant, "done", None, None),
        ];
        let t2 = shell_turn(
            &[("cargo test", "test result: ok. 1 passed; 0 failed", false)],
            Some("pass | tests | Tests | cargo test"),
        );
        let running = std::collections::HashSet::new();
        let mut cache = ResultCardCache::default();
        let mut state = xade_proof::CheckState::default();
        let _ = cache.get(
            &t1,
            &mut state,
            Path::new("/w"),
            ProviderId::Claude,
            &running,
            None,
        );
        let data = cache
            .get(
                &t2,
                &mut state,
                Path::new("/w"),
                ProviderId::Claude,
                &running,
                None,
            )
            .clone();
        assert_eq!(
            row_named(&data, "tests").dir,
            Some(xade_proof::CheckDir::Known(PathBuf::from("/other/wt")))
        );

        // The earlier turn changed (rewind or history reload): the later turn has the same key
        // but its cached state is stale and must be rebuilt from the new state.
        let t1_changed = vec![
            msg(Role::User, "run", None, None),
            msg(Role::Assistant, "done", None, None),
        ];
        let mut state = xade_proof::CheckState::default();
        let _ = cache.get(
            &t1_changed,
            &mut state,
            Path::new("/w"),
            ProviderId::Claude,
            &running,
            None,
        );
        let data = cache
            .get(
                &t2,
                &mut state,
                Path::new("/w"),
                ProviderId::Claude,
                &running,
                None,
            )
            .clone();
        assert_eq!(
            row_named(&data, "tests").dir,
            Some(xade_proof::CheckDir::Known(PathBuf::from("/w")))
        );

        // A late tool result changes the earlier turn's key and state.
        let t1_pending = vec![msg(Role::User, "run", None, None), enter_call.clone()];
        let mut cache = ResultCardCache::default();
        let mut state = xade_proof::CheckState::default();
        let _ = cache.get(
            &t1_pending,
            &mut state,
            Path::new("/w"),
            ProviderId::Claude,
            &running,
            None,
        );
        let data = cache
            .get(
                &t2,
                &mut state,
                Path::new("/w"),
                ProviderId::Claude,
                &running,
                None,
            )
            .clone();
        assert_eq!(
            row_named(&data, "tests").dir,
            Some(xade_proof::CheckDir::Known(PathBuf::from("/w")))
        );
        let t1_late = vec![
            msg(Role::User, "run", None, None),
            enter_call,
            enter_res,
            msg(Role::Assistant, "done", None, None),
        ];
        let _ = cache.get(
            &t1_late,
            &mut state,
            Path::new("/w"),
            ProviderId::Claude,
            &running,
            None,
        );
        let data = cache
            .get(
                &t2,
                &mut state,
                Path::new("/w"),
                ProviderId::Claude,
                &running,
                None,
            )
            .clone();
        assert_eq!(
            row_named(&data, "tests").dir,
            Some(xade_proof::CheckDir::Known(PathBuf::from("/other/wt")))
        );
    }

    fn observed_folder_row(
        dir: xade_proof::CheckDir,
        foreign: bool,
        branch: Option<&str>,
        at: OffsetDateTime,
    ) -> CheckRow {
        let mut row = run_row(CheckStatus::Passed, "tests", "cargo test");
        row.started_at = Some(at);
        row.ended_at = Some(at + Duration::seconds(1));
        row.dir = Some(dir);
        row.foreign = foreign;
        row.branch = branch.map(str::to_string);
        row
    }

    fn drawn_texts<S>(h: &egui_kittest::Harness<'_, S>) -> Vec<String> {
        h.output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn folder_footer_renders_single_foreign_unknown_multi_and_omits_unobserved() {
        let t = &crate::i18n::EN.chat;
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);

        let data = TurnResultData {
            checks: vec![observed_folder_row(
                xade_proof::CheckDir::Known(PathBuf::from("/tmp")),
                false,
                Some("main"),
                base,
            )],
            ..Default::default()
        };
        let h = updated_footer_harness(data.clone(), None, 760.0);
        let texts = drawn_texts(&h);
        let session_label = format!("tmp \u{00b7} {} main", icons::GIT_BRANCH);
        assert!(texts.iter().any(|text| text == &session_label), "{texts:?}");
        let folders = footer_folders(&data.checks).unwrap();
        let tip = footer_folders_tooltip(&folders, t);
        assert!(tip.contains("/tmp \u{00b7} main"), "{tip}");

        let data = TurnResultData {
            checks: vec![observed_folder_row(
                xade_proof::CheckDir::Known(PathBuf::from("/other/wt")),
                true,
                Some("wt-branch"),
                base,
            )],
            ..Default::default()
        };
        let h = updated_footer_harness(data.clone(), None, 760.0);
        let texts = drawn_texts(&h);
        let foreign_label = format!("/other/wt \u{00b7} {} wt-branch", icons::GIT_BRANCH);
        assert!(texts.iter().any(|text| text == &foreign_label), "{texts:?}");
        let folders = footer_folders(&data.checks).unwrap();
        let tip = footer_folders_tooltip(&folders, t);
        assert!(tip.contains("/other/wt \u{00b7} wt-branch"), "{tip}");
        assert!(tip.contains(t.checks_folder_foreign_note), "{tip}");

        let data = TurnResultData {
            checks: vec![observed_folder_row(
                xade_proof::CheckDir::Unknown,
                true,
                None,
                base,
            )],
            ..Default::default()
        };
        let h = updated_footer_harness(data.clone(), None, 760.0);
        let texts = drawn_texts(&h);
        assert!(
            texts.iter().any(|text| text == t.checks_folder_unknown),
            "{texts:?}"
        );
        let folders = footer_folders(&data.checks).unwrap();
        assert_eq!(
            footer_folders_tooltip(&folders, t),
            t.checks_unknown_dir_tip
        );

        let data = TurnResultData {
            checks: vec![
                observed_folder_row(
                    xade_proof::CheckDir::Known(PathBuf::from("/tmp")),
                    false,
                    Some("main"),
                    base,
                ),
                observed_folder_row(
                    xade_proof::CheckDir::Known(PathBuf::from("/other/wt")),
                    true,
                    Some("wt-branch"),
                    base,
                ),
            ],
            ..Default::default()
        };
        let h = updated_footer_harness(data.clone(), None, 760.0);
        let texts = drawn_texts(&h);
        let multi = (t.checks_folders_count)(2);
        assert!(texts.iter().any(|text| text == &multi), "{texts:?}");
        let folders = footer_folders(&data.checks).unwrap();
        let tip = footer_folders_tooltip(&folders, t);
        assert!(tip.contains("/tmp \u{00b7} main"), "{tip}");
        assert!(tip.contains("/other/wt \u{00b7} wt-branch"), "{tip}");

        let unobserved = TurnResultData {
            checks: vec![run_row(CheckStatus::Passed, "tests", "cargo test")],
            ..Default::default()
        };
        assert!(footer_folders(&unobserved.checks).is_none());
        let h = updated_footer_harness(unobserved, None, 760.0);
        let texts = drawn_texts(&h);
        assert!(
            !texts.iter().any(|text| text.contains("folder")),
            "no footer folder row for an unobserved row: {texts:?}"
        );
    }

    #[test]
    fn folder_footer_groups_non_foreign_folders_and_lists_other_branches_in_hover() {
        let t = &crate::i18n::EN.chat;
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let root = observed_folder_row(
            xade_proof::CheckDir::Known(PathBuf::from("/tmp")),
            false,
            Some("main"),
            base,
        );
        let site = observed_folder_row(
            xade_proof::CheckDir::Known(PathBuf::from("/tmp/site")),
            false,
            Some("feat"),
            base + Duration::seconds(10),
        );
        let folders = footer_folders(&[root.clone(), site.clone()]).unwrap();
        assert_eq!(
            folders.entries.len(),
            1,
            "root and site are one non-foreign checkout entry"
        );
        let tip = footer_folders_tooltip(&folders, t);
        assert!(tip.contains("/tmp \u{00b7} main"), "{tip}");
        assert!(tip.contains("/tmp/site \u{00b7} feat"), "{tip}");
        let data = TurnResultData {
            checks: vec![root.clone(), site.clone()],
            ..Default::default()
        };
        let h = updated_footer_harness(data, None, 760.0);
        let texts = drawn_texts(&h);
        let label = format!("tmp \u{00b7} {} feat", icons::GIT_BRANCH);
        assert!(
            texts.iter().any(|text| text == &label),
            "one entry shows the session folder and latest branch: {texts:?}"
        );
        assert!(!texts
            .iter()
            .any(|text| text == &(t.checks_folders_count)(2)));

        // Every run in the same subfolder shows that subfolder.
        let site_old = observed_folder_row(
            xade_proof::CheckDir::Known(PathBuf::from("/tmp/site")),
            false,
            Some("main"),
            base,
        );
        let folders = footer_folders(&[site_old.clone(), site.clone()]).unwrap();
        assert_eq!(folders.entries.len(), 1);
        let data = TurnResultData {
            checks: vec![
                site_old,
                observed_folder_row(
                    xade_proof::CheckDir::Known(PathBuf::from("/tmp/site")),
                    false,
                    Some("feat"),
                    base + Duration::seconds(10),
                ),
            ],
            ..Default::default()
        };
        let h = updated_footer_harness(data, None, 760.0);
        let texts = drawn_texts(&h);
        let sub_label = format!("site \u{00b7} {} feat", icons::GIT_BRANCH);
        assert!(texts.iter().any(|text| text == &sub_label), "{texts:?}");

        // Root plus a worktree is two entries.
        let worktree = observed_folder_row(
            xade_proof::CheckDir::Known(PathBuf::from("/other/wt")),
            true,
            Some("wt"),
            base,
        );
        let folders = footer_folders(&[root.clone(), worktree.clone()]).unwrap();
        assert_eq!(folders.entries.len(), 2);
        let data = TurnResultData {
            checks: vec![root, worktree],
            ..Default::default()
        };
        let h = updated_footer_harness(data, None, 760.0);
        let texts = drawn_texts(&h);
        assert!(
            texts
                .iter()
                .any(|text| text == &(t.checks_folders_count)(2)),
            "{texts:?}"
        );
    }

    #[test]
    fn folder_footer_middle_truncates_the_path_then_truncates_the_branch() {
        let measure = |text: &str| text.chars().count() as f32;
        let path = "/w/projects/very-long-name/src/deep/module";
        let branch = "feature/some-long-branch-name";
        let full = fit_footer_label(path, Some(branch), 1_000.0, &measure);
        assert_eq!(
            full,
            format!("{path} \u{00b7} {} {branch}", icons::GIT_BRANCH)
        );
        let medium = fit_footer_label(path, Some(branch), 55.0, &measure);
        assert!(medium.contains(branch), "branch stays whole: {medium}");
        let path_part = medium.split(" \u{00b7} ").next().unwrap();
        assert!(path_part.contains('\u{2026}'), "{medium}");
        assert!(
            path_part.starts_with("/w/") && path_part.ends_with("module"),
            "{medium}"
        );
        let narrow = fit_footer_label(path, Some(branch), 14.0, &measure);
        assert!(narrow.chars().count() <= 14, "{narrow}");
        assert!(narrow.contains('\u{2026}'), "{narrow}");
        assert!(!narrow.contains(branch), "{narrow}");

        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let data = TurnResultData {
            checks: vec![observed_folder_row(
                xade_proof::CheckDir::Known(PathBuf::from("/tmp/very-long-nested-project-folder")),
                false,
                Some("feature/very-long-branch"),
                base,
            )],
            ..Default::default()
        };
        let h = updated_footer_harness(data, None, 200.0);
        let texts = drawn_texts(&h);
        assert!(
            texts.iter().any(|text| text.contains('\u{2026}')),
            "{texts:?}"
        );
        for text in &texts {
            assert!(text.chars().count() < 80, "wrapped text: {text}");
        }
    }

    #[test]
    fn row_estimate_matches_drawn_height_with_the_folder_footer() {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let data = TurnResultData {
            checks: vec![observed_folder_row(
                xade_proof::CheckDir::Known(PathBuf::from("/tmp")),
                false,
                Some("main"),
                base,
            )],
            ..Default::default()
        };
        let h = updated_footer_harness(data.clone(), None, 760.0);
        let drawn = h
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                    Some(rect.rect.height())
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        let media = MediaCache::default();
        let est = row_estimate_with_error(
            Some(&h.ctx),
            &data,
            0,
            true,
            false,
            CardMode::Full,
            &media,
            None,
            true,
            false,
            760.0,
        );
        assert!((drawn - est).abs() < 0.5, "drawn {drawn} vs estimate {est}");
        let mut without_dir = data.clone();
        without_dir.checks[0].dir = None;
        let est_without = row_estimate_with_error(
            Some(&h.ctx),
            &without_dir,
            0,
            true,
            false,
            CardMode::Full,
            &media,
            None,
            true,
            false,
            760.0,
        );
        assert!(
            (est - est_without - (CHECKS_FILES_DIVIDER + CHECK_DIR_HEIGHT)).abs() < 0.5,
            "folder row and its divider: {est} vs {est_without}"
        );

        // When Triggered by is also present, folder + branch share the same single footer row.
        let h_both = updated_footer_harness(
            data.clone(),
            Some((ProviderId::Claude, "claude-opus-5-6", base)),
            760.0,
        );
        let drawn_both = h_both
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == theme::card_fill() => {
                    Some(rect.rect.height())
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        let est_both = row_estimate_with_error(
            Some(&h_both.ctx),
            &data,
            0,
            true,
            false,
            CardMode::Full,
            &media,
            None,
            true,
            true,
            760.0,
        );
        assert!(
            (drawn_both - est_both).abs() < 0.5,
            "combined footer drawn {drawn_both} vs estimate {est_both}"
        );
        assert!(
            (est_both - est).abs() < 0.5,
            "inline folder adds no extra row over triggered_by: {est_both} vs {est}"
        );
        let texts = drawn_texts(&h_both);
        assert!(
            texts.iter().any(|t| t.contains("claude-opus-5-6")),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("tmp") && t.contains("main")),
            "{texts:?}"
        );
    }

    struct ShellInfoState {
        data: TurnResultData,
        media: MediaCache,
    }

    fn shell_info_harness(
        data: TurnResultData,
        expanded: bool,
        triggered_by: bool,
    ) -> egui_kittest::Harness<'static, ShellInfoState> {
        use egui_kittest::kittest::Queryable;
        let state = ShellInfoState {
            data,
            media: MediaCache::default(),
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([760.0, 600.0])
            .with_context_setup(theme::apply)
            .build_ui_state(
                move |ui, state: &mut ShellInfoState| {
                    let _ = show(
                        ui,
                        &state.media,
                        CardView {
                            id: Uuid::nil(),
                            data: &state.data,
                            cwd: Path::new("/tmp"),
                            workspace_last_edit: None,
                            app_started_at: OffsetDateTime::UNIX_EPOCH,
                            files: &[],
                            source: Source::Edits,
                            reviewers: &[],
                            review: ReviewState::Idle,
                            owner: ShaderOwner::None,
                            mode: CardMode::Full,
                            checks_enabled: true,
                            current: true,
                            busy: false,
                            checks_loading: false,
                            running_checks: &[],
                            local_check_name: None,
                            run_all: false,
                            local_check_error: None,
                            can_ask_agent: true,
                            triggered_by: triggered_by.then_some((
                                ProviderId::Claude,
                                "opus-4",
                                OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(1_000),
                            )),
                        },
                    );
                },
                state,
            );
        h.run_steps(5);
        if expanded && !changes_summary::is_expanded(&h.ctx, Uuid::nil()) {
            h.get_by_label(crate::i18n::EN.chat.result_show_checks_files)
                .click();
            h.run_steps(5);
        }
        h
    }

    #[test]
    fn shell_wrapper_info_icon_shows_only_when_inactive_and_checks_exist() {
        use egui_kittest::kittest::Queryable;
        let tip = crate::i18n::EN
            .chat
            .checks_shell_wrapper_unsupported_provider;
        let check_data = |reason: Option<ShellProxyInactiveReason>| TurnResultData {
            checks: vec![run_row(CheckStatus::Passed, "tests", "cargo test")],
            shell_proxy_inactive: reason,
            ..TurnResultData::default()
        };
        let inactive = ShellProxyInactiveReason::UnsupportedProvider;
        let collapsed_inactive = shell_info_harness(check_data(Some(inactive)), false, true);
        assert_eq!(collapsed_inactive.query_all_by_label(tip).count(), 1);
        let collapsed_active = shell_info_harness(check_data(None), false, true);
        assert_eq!(collapsed_active.query_all_by_label(tip).count(), 0);
        let collapsed_no_checks = shell_info_harness(
            TurnResultData {
                shell_proxy_inactive: Some(inactive),
                ..TurnResultData::default()
            },
            false,
            true,
        );
        assert_eq!(collapsed_no_checks.query_all_by_label(tip).count(), 0);

        // Expanded: one icon on the summary row and one on the last footer row.
        let expanded_inactive = shell_info_harness(check_data(Some(inactive)), true, true);
        assert_eq!(expanded_inactive.query_all_by_label(tip).count(), 2);
        let expanded_active = shell_info_harness(check_data(None), true, true);
        assert_eq!(expanded_active.query_all_by_label(tip).count(), 0);

        // With no other footer content, no standalone footer icon is drawn: the summary icon stays.
        let expanded_summary_only = shell_info_harness(check_data(Some(inactive)), true, false);
        assert_eq!(expanded_summary_only.query_all_by_label(tip).count(), 1);
        assert_eq!(
            shell_proxy_tip(ShellProxyInactiveReason::Disabled),
            crate::i18n::EN.chat.checks_shell_wrapper_disabled
        );
        assert_eq!(
            shell_proxy_tip(ShellProxyInactiveReason::UnsupportedProvider),
            crate::i18n::EN
                .chat
                .checks_shell_wrapper_unsupported_provider
        );
    }
}
