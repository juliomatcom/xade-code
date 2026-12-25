//! The live result card after a finished turn: what its checks did, an optional
//! before/after preview, the files it changed and the next-step buttons.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use egui::RichText;
use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role, TaskEnd};

use crate::chat::changes_summary::{self, FileChange, ReviewState, Source};
use crate::chat::checks::{
    self, CheckRow, CheckStatus, ChecksBlock, ReportedCheck, ReportedStatus,
};
use crate::chat::conversation::{mark_column, AVATAR};
use crate::chat::media::{MediaCache, MediaKey, MediaState, Zoom};
use crate::chat::rich::blocks::{RichBlock, RichBlocksCache};
use crate::chat::shader::ShaderOwner;
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::windows::preview::PreviewContent;

/// What a shell command was checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckKind {
    Build,
    Tests,
}

/// What the command itself said, before freshness is considered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    Failed,
    Passed,
    Ran,
    /// A background command that has not ended.
    Running,
    /// A background command that ended with no result: interrupted, or its session closed.
    Stopped,
}

/// One shell call Xade observed in a turn, regardless of whether it looks like a build or test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedCheck {
    /// The command as the tool received it, trimmed.
    pub command: String,
    /// The command tokens without redirections, joined by spaces.
    pub normalized_cmd: String,
    /// Shell-like tokens without redirections, for compound detection.
    pub tokens: Vec<String>,
    /// The command's shell segments, each without redirections/environment prefixes.
    pub segments: Vec<Vec<String>>,
    /// The outcome of each shell segment, aligned with `segments`.
    pub segment_outcomes: Vec<CheckOutcome>,
    /// Whether that outcome is the segment's own printed exit code, aligned with `segments`.
    pub segment_exact: Vec<bool>,
    /// The check kind when `detect_command` recognizes the command.
    pub kind: Option<CheckKind>,
    /// Whether the command combines more than one shell segment.
    pub compound: bool,
    pub outcome: CheckOutcome,
    /// Whether a test segment ran zero tests.
    pub zero_tests: bool,
    /// When the tool call started.
    pub started_at: OffsetDateTime,
    /// When the tool result arrived; `None` for a background command.
    pub ended_at: Option<OffsetDateTime>,
    /// The tool call's id, when the command went on in the background.
    pub background_call: Option<String>,
    /// The tool call's id, when its output can be opened; `None` for background and subagent runs.
    pub call_id: Option<String>,
}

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
    /// Send a visible message asking the model to fix the failed checks.
    FixFailed(String),
    /// Open the output of a check's tool call.
    OpenOutput(String),
}

/// Per-turn result data, keyed by `(last message id, turn len)`.
#[derive(Default)]
pub struct ResultCardCache(HashMap<(Uuid, usize), TurnResultData>);

static EMPTY: TurnResultData = TurnResultData {
    checks: Vec::new(),
    background: false,
    checks_cut: 0,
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
    /// The result data of a finished `turn`, computed once. `running` holds the tool calls whose
    /// background command has not ended: clear the cache when it changes.
    pub fn get(
        &mut self,
        turn: &[Message],
        cwd: &Path,
        provider: ProviderId,
        running: &HashSet<String>,
    ) -> &TurnResultData {
        let Some(last) = turn.last() else {
            return &EMPTY;
        };
        self.0
            .entry((last.id, turn.len()))
            .or_insert_with(|| extract(turn, cwd, provider, running))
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

/// Row estimate for the virtualized transcript: the new 42 px row, the picture cap and
/// expanded checks/files under the same arrow. Closed by default; matches the drawn heights.
pub fn row_estimate(
    data: &TurnResultData,
    files: usize,
    open: bool,
    show_all: bool,
    mode: CardMode,
    media: &MediaCache,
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
    if open && row_present {
        let (checks_rows, checks_cut) = if mode.has_checks() {
            (data.checks.len(), data.checks_cut)
        } else {
            (0, 0)
        };
        let has_checks = checks_rows > 0 || checks_cut > 0;
        let has_files = files > 0;
        if has_checks || has_files {
            height += changes_summary::CARD_EXPANDED_TOP + changes_summary::CARD_EXPANDED_BOTTOM;
            if has_checks {
                height += checks_expanded_height(checks_rows, checks_cut);
                if mode == CardMode::Full
                    && data
                        .checks
                        .iter()
                        .any(|row| row.status == CheckStatus::Failed)
                {
                    height += FIX_BUTTON_HEIGHT;
                }
            }
            if has_checks && has_files {
                height += CHECKS_FILES_DIVIDER;
            }
            if has_files {
                height += changes_summary::files_expanded_height(files, show_all);
            }
        }
    }
    height
}

/// The room between the expanded checks and files, with the line in its middle.
const CHECKS_FILES_DIVIDER: f32 = 13.0;
/// The space and "Fix failed" button under the expanded checks of a current card.
const FIX_BUTTON_HEIGHT: f32 = 24.0;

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

fn extract(
    turn: &[Message],
    cwd: &Path,
    provider: ProviderId,
    running: &HashSet<String>,
) -> TurnResultData {
    let observed = observed_shell_checks(turn, provider, running);
    let (view, checks_off, report) = extract_checks_report(turn);
    let checks_cut = report.as_ref().map_or(0, |report| report.cut);
    let reported = report.is_some();
    let report = report.map(|report| report.checks);
    let background = has_background_row(report.as_deref(), &observed);
    let checks = resolve_checks(report, &observed);
    let only_checks = reply_is_only_checks(turn);
    let saw_failure = checks.iter().any(|row| row.status == CheckStatus::Failed);
    let (before_after, last_visual, last_picture) = visuals(turn, cwd);
    TurnResultData {
        checks,
        background,
        checks_cut,
        view,
        checks_off,
        reported,
        only_checks,
        saw_failure,
        before_after,
        last_visual,
        last_picture,
    }
}

/// The markers and checks report of the turn's final assistant reply.
fn extract_checks_report(turn: &[Message]) -> (bool, bool, Option<checks::ChecksReport>) {
    let mut cache = RichBlocksCache::default();
    for m in turn.iter().filter(|m| m.role == Role::Assistant).rev() {
        let text = m.content_text.as_str();
        let blocks = cache.blocks(m.id, text);
        for block in blocks.iter().rev() {
            if let RichBlock::Checks { source } = block.view(text) {
                match checks::parse_checks(source) {
                    Some(ChecksBlock::View) => return (true, false, None),
                    Some(ChecksBlock::Off) => return (false, true, None),
                    Some(ChecksBlock::Report(report)) => return (false, false, Some(report)),
                    None => {}
                }
            }
        }
    }
    (false, false, None)
}

/// Every shell tool call in the turn, including shell runs saved from subagent calls.
/// Ordinary commands stay for matching reported checks; recognition (`kind`) marks the commands
/// that can stand in for checks on their own.
fn observed_shell_checks(
    turn: &[Message],
    provider: ProviderId,
    running: &HashSet<String>,
) -> Vec<ObservedCheck> {
    let results: HashMap<&str, &Message> = turn
        .iter()
        .filter(|m| m.role == Role::ToolResult)
        .filter_map(|m| Some((m.tool_use_id.as_deref()?, m)))
        .collect();
    let mut observed: Vec<ObservedCheck> = Vec::new();
    // Claude writes a whole batch of calls before running them one by one, so a call starts
    // no earlier than the results of the calls before it.
    let mut ran_after: Option<OffsetDateTime> = None;
    for call in turn.iter().filter(|m| m.role == Role::ToolCall) {
        let started_at = match ran_after {
            Some(at) if provider == ProviderId::Claude => call.created_at.max(at),
            _ => call.created_at,
        };
        if let Some(done) = call.tool_use_id.as_deref().and_then(|id| results.get(id)) {
            ran_after = Some(ran_after.map_or(done.created_at, |at| at.max(done.created_at)));
        }
        let Some(tool) = call.tool_name.as_deref() else {
            continue;
        };
        let Some(id) = call.tool_use_id.as_deref() else {
            continue;
        };
        let Some(result) = results.get(id) else {
            continue;
        };
        let payload = call.tool_payload_json.as_deref().unwrap_or_default();
        if !xade_runtime::is_shell_tool(tool) {
            for run in xade_core::subagent_shell(result.tool_payload_json.as_deref()) {
                let started_at = OffsetDateTime::from_unix_timestamp_nanos(
                    i128::from(run.started_at) * 1_000_000,
                )
                .unwrap_or(OffsetDateTime::UNIX_EPOCH);
                let subagent_payload = serde_json::json!({"command": run.command}).to_string();
                let command = unwrap_shell(&run.command).into_owned();
                observed.push(observe_command(
                    provider,
                    "Bash",
                    &subagent_payload,
                    command,
                    false,
                    &run.output,
                    run.is_error,
                    None,
                    started_at,
                    None,
                    id,
                    false,
                    run.cut,
                    None,
                ));
            }
            continue;
        }
        let Some((command, background)) = shell_command(tool, payload) else {
            continue;
        };
        let background_result =
            xade_core::is_background_result(result.tool_payload_json.as_deref());
        let ended_at = if background || background_result {
            None
        } else {
            Some(result.created_at)
        };
        observed.push(observe_command(
            provider,
            tool,
            payload,
            command,
            background,
            &result.content_text,
            result.is_error,
            result.tool_payload_json.as_deref(),
            started_at,
            ended_at,
            id,
            running.contains(id),
            false,
            (!background && !background_result).then(|| id.to_string()),
        ));
    }
    observed
}

#[allow(clippy::too_many_arguments)]
fn observe_command(
    provider: ProviderId,
    tool: &str,
    payload: &str,
    command: String,
    background: bool,
    output: &str,
    is_error: bool,
    structured_json: Option<&str>,
    started_at: OffsetDateTime,
    ended_at: Option<OffsetDateTime>,
    call_id: &str,
    running: bool,
    cut: bool,
    output_call: Option<String>,
) -> ObservedCheck {
    let outcome = observe_outcome(
        provider,
        tool,
        payload,
        &command,
        background,
        output,
        is_error,
        structured_json,
        running,
    );
    let tokens = command_tokens(&command);
    let kind = detect_command(&command).map(|(kind, _)| kind);
    let raw_segments = split_segments(&command);
    let compound = raw_segments.len() > 1;
    let background_result = xade_core::is_background_result(structured_json);
    // A background run prints nothing here, so only its exit code speaks for its steps.
    let last_check = background_result && ends_in_its_only_check(&command);
    let command_unmasked = unmasked(&command);
    let trusted = outcome == CheckOutcome::Passed
        && command_unmasked
        && trusted_exit(provider, structured_json);
    let mut segments = Vec::new();
    let mut segment_outcomes = Vec::new();
    let mut segment_exact = Vec::new();
    let mut outcome = outcome;
    if cut && !trusted && outcome == CheckOutcome::Passed {
        outcome = CheckOutcome::Ran;
    }
    let whole = outcome;
    let mut zero_tests = false;
    for (i, &raw) in raw_segments.iter().enumerate() {
        let segment = matching_tokens(raw);
        if segment.is_empty() || !is_command_segment(raw) {
            continue;
        }
        let detected = segment_detect(raw);
        let printed = (!background)
            .then(|| printed_exit(&command, &raw_segments, i, output))
            .flatten()
            // A zero next to failure text proves nothing.
            .filter(|code| *code != 0 || !shows_failure(output));
        let own_exit = last_check && i + 1 == raw_segments.len();
        segment_exact.push(printed.is_some() || own_exit);
        if printed.is_some_and(|code| code != 0) && detected.is_some() {
            outcome = CheckOutcome::Failed;
        }
        let mut segment_outcome = if let Some(code) = printed {
            if code == 0 {
                CheckOutcome::Passed
            } else {
                CheckOutcome::Failed
            }
        } else if whole != CheckOutcome::Passed || trusted || own_exit {
            whole
        } else if let Some((kind, runner)) = detected {
            if has_success_marker(kind, runner, output) {
                CheckOutcome::Passed
            } else {
                CheckOutcome::Ran
            }
        } else {
            CheckOutcome::Ran
        };
        if !cut && segment_outcome == CheckOutcome::Passed {
            if let Some((kind, runner)) = detected {
                if kind == CheckKind::Tests && ran_zero_tests(runner, output) {
                    segment_outcome = CheckOutcome::Ran;
                    zero_tests = true;
                }
            }
        }
        segments.push(segment);
        segment_outcomes.push(segment_outcome);
    }
    if zero_tests && outcome == CheckOutcome::Passed {
        outcome = CheckOutcome::Ran;
    }
    ObservedCheck {
        normalized_cmd: normalize_command(&command),
        tokens,
        segments,
        segment_outcomes,
        segment_exact,
        kind,
        compound,
        command,
        outcome,
        zero_tests: zero_tests && command_unmasked,
        started_at,
        ended_at,
        background_call: background_result.then(|| call_id.to_string()),
        call_id: output_call,
    }
}

fn shows_failure(output: &str) -> bool {
    has_uppercase_failed(output) || has_error_line(output) || nonzero_failed(output)
}

/// The exit code the command itself printed for segment `i`: an `echo` with `$?` right after it
/// (`./check.sh; echo "exit $?"`) and exactly one output line saying it. After a pipe `$?`
/// belongs to the last command, so a piped segment has none.
fn printed_exit(command: &str, segments: &[&str], i: usize, output: &str) -> Option<i64> {
    let (next, echo) = segments
        .iter()
        .enumerate()
        .skip(i + 1)
        .find(|(_, s)| !s.trim().is_empty())?;
    let offset = |s: &str| s.as_ptr() as usize - command.as_ptr() as usize;
    let between = command.get(offset(segments[i]) + segments[i].len()..offset(segments[next]))?;
    if between.replace("||", "").contains('|') {
        return None;
    }
    let words = shell_words(echo);
    if words.first()? != "echo" || words != command_tokens(echo) {
        return None;
    }
    let text = words[1..].join(" ");
    let (before, after) = text.split_once("$?")?;
    if [before, after].iter().any(|t| t.contains(['$', '`'])) {
        return None;
    }
    let mut codes = output.lines().filter_map(|line| {
        let code = line.trim().strip_prefix(before.trim_start())?;
        let code = code.strip_suffix(after.trim_end())?;
        (!code.is_empty() && code.bytes().all(|b| b.is_ascii_digit())).then_some(code)
    });
    let code = codes.next()?.parse().ok()?;
    codes.next().is_none().then_some(code)
}

/// The shell command and background flag of a tool call payload.
pub(crate) fn shell_command(_tool: &str, payload_json: &str) -> Option<(String, bool)> {
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let raw = xade_runtime::shell_command(&payload)?;
    let command = unwrap_shell(raw).into_owned();
    let background = payload
        .get("run_in_background")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Some((command, background))
}

#[allow(clippy::too_many_arguments)]
fn observe_outcome(
    provider: ProviderId,
    tool: &str,
    payload: &str,
    command: &str,
    background: bool,
    result_text: &str,
    is_error: bool,
    structured_json: Option<&str>,
    running: bool,
) -> CheckOutcome {
    if is_error || structured_exit_code(structured_json).is_some_and(|code| code != 0) {
        return CheckOutcome::Failed;
    }
    // Its result only says it started: the saved end wins, then whether it still runs.
    if xade_core::is_background_result(structured_json) {
        return match xade_core::background_end(structured_json) {
            Some(TaskEnd::Completed) if unmasked(command) || ends_in_its_only_check(command) => {
                CheckOutcome::Passed
            }
            Some(TaskEnd::Completed) => CheckOutcome::Ran,
            Some(TaskEnd::Failed) => CheckOutcome::Failed,
            None if running => CheckOutcome::Running,
            Some(TaskEnd::Stopped) | None => CheckOutcome::Stopped,
        };
    }
    if background {
        return CheckOutcome::Ran;
    }
    if let Some(outcome) = exit_verdict(provider, command, result_text, structured_json) {
        return outcome;
    }
    let classified = match structured_json {
        Some(structured) => classify_check_structured(
            provider,
            tool,
            payload,
            result_text,
            false,
            Some(structured),
        ),
        None => classify_check(provider, tool, payload, result_text, false),
    };
    if let Some((_, outcome, _)) = classified {
        return outcome;
    }
    if shows_failure(result_text) {
        return CheckOutcome::Failed;
    }
    CheckOutcome::Ran
}

/// The outcome a trusted exit 0 proves, `None` when the exit code is not the command's own or
/// not known.
fn exit_verdict(
    provider: ProviderId,
    command: &str,
    output: &str,
    structured_json: Option<&str>,
) -> Option<CheckOutcome> {
    if !(unmasked(command) && trusted_exit(provider, structured_json)) {
        return None;
    }
    let all_recognized = split_segments(command).into_iter().all(|step| {
        let tokens = matching_tokens(step);
        if tokens.is_empty() || !is_command_segment(step) {
            return true;
        }
        is_neutral_step(&tokens) || segment_detect(step).is_some()
    });
    if all_recognized || !shows_failure(output) {
        Some(CheckOutcome::Passed)
    } else {
        Some(CheckOutcome::Ran)
    }
}

/// Whether an exit-free result proves the command succeeded. Claude and Codex report a real
/// error state; Antigravity, OpenCode/Local, Grok and Copilot are trusted only with a structured
/// `exit_code` of 0, because a timeout moves the command to the background with no exit code.
fn trusted_exit(provider: ProviderId, structured_json: Option<&str>) -> bool {
    match provider {
        ProviderId::Claude | ProviderId::Codex => true,
        ProviderId::Antigravity
        | ProviderId::OpenCode
        | ProviderId::Local
        | ProviderId::Grok
        | ProviderId::Copilot => structured_exit_code(structured_json) == Some(0),
    }
}

/// The shell exit code carried in a provider tool result's structured JSON, when present.
fn structured_exit_code(structured_json: Option<&str>) -> Option<i64> {
    let value: serde_json::Value = serde_json::from_str(structured_json?).ok()?;
    let code = value.get(xade_core::SHELL_EXIT_CODE_KEY)?;
    code.as_i64()
        .or_else(|| code.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Applies Xade's evidence to the model's report, adds omitted observed failures, and puts
/// failed rows first.
fn resolve_checks(report: Option<Vec<ReportedCheck>>, observed: &[ObservedCheck]) -> Vec<CheckRow> {
    let mut rows = Vec::new();
    match report {
        None => {
            let mut latest: Vec<&ObservedCheck> = Vec::new();
            for obs in observed.iter().filter(|o| o.kind.is_some()) {
                if let Some(old) = latest
                    .iter_mut()
                    .find(|old| old.normalized_cmd == obs.normalized_cmd)
                {
                    if obs.started_at >= old.started_at {
                        *old = obs;
                    }
                } else {
                    latest.push(obs);
                }
            }
            for obs in latest {
                if obs.outcome == CheckOutcome::Failed && observed_fixed(obs, observed, None) {
                    continue;
                }
                let (status, started_at) = match obs.outcome {
                    CheckOutcome::Failed => (CheckStatus::Failed, None),
                    CheckOutcome::Passed => (CheckStatus::Passed, Some(obs.started_at)),
                    CheckOutcome::Ran => (CheckStatus::Ran, None),
                    CheckOutcome::Running => (CheckStatus::Running, None),
                    CheckOutcome::Stopped => (CheckStatus::Stopped, None),
                };
                let no_tests = obs_no_tests(obs, status);
                let ended_at = started_at.and(obs.ended_at);
                let was_failing = status == CheckStatus::Passed
                    && observed.iter().any(|failed| {
                        failed.outcome == CheckOutcome::Failed && fixes(obs, failed, observed, None)
                    });
                rows.push(CheckRow {
                    status,
                    name: checks::short_command(&obs.command),
                    description: String::new(),
                    detail: obs.command.clone(),
                    detail_is_command: true,
                    started_at,
                    ended_at,
                    no_tests,
                    was_failing,
                    output_call: obs.call_id.clone(),
                });
            }
        }
        Some(report) => {
            let entries: Vec<(ReportedStatus, Vec<String>, String)> = report
                .iter()
                .filter(|check| matches!(check.status, ReportedStatus::Pass | ReportedStatus::Fail))
                .map(|check| {
                    let tokens = matching_tokens(&unwrap_shell(&check.detail));
                    (check.status, tokens, check.detail.clone())
                })
                .filter(|(_, tokens, _)| !tokens.is_empty())
                .collect();
            for check in &report {
                let latest = latest_matching(observed, &check.detail);
                let name = check.name.clone();
                let description = check.description.clone();
                let detail = check.detail.clone();
                match check.status {
                    ReportedStatus::Pass => {
                        let output_call = latest
                            .as_ref()
                            .and_then(|matched| matched.obs.call_id.clone());
                        let (status, started_at, ended_at, no_tests, was_failing) = match latest {
                            None => (CheckStatus::NotConfirmed, None, None, false, false),
                            Some(matched) => {
                                let (status, started_at) = match matched.outcome {
                                    CheckOutcome::Passed => {
                                        (CheckStatus::Passed, Some(matched.obs.started_at))
                                    }
                                    CheckOutcome::Ran => {
                                        (CheckStatus::PassedReported, Some(matched.obs.started_at))
                                    }
                                    CheckOutcome::Failed => {
                                        if matched.exact {
                                            (CheckStatus::Failed, Some(matched.obs.started_at))
                                        } else {
                                            (CheckStatus::NotConfirmed, None)
                                        }
                                    }
                                    CheckOutcome::Running => (CheckStatus::Running, None),
                                    CheckOutcome::Stopped => (CheckStatus::Stopped, None),
                                };
                                let ended_at = started_at.and(matched.obs.ended_at);
                                let was_failing = status == CheckStatus::Passed
                                    && observed.iter().any(|failed| {
                                        failed.outcome == CheckOutcome::Failed
                                            && fixes(
                                                matched.obs,
                                                failed,
                                                observed,
                                                Some(report.as_slice()),
                                            )
                                    });
                                (
                                    status,
                                    started_at,
                                    ended_at,
                                    obs_no_tests(matched.obs, status),
                                    was_failing,
                                )
                            }
                        };
                        rows.push(CheckRow {
                            status,
                            name,
                            description,
                            detail,
                            detail_is_command: true,
                            started_at,
                            ended_at,
                            no_tests,
                            was_failing,
                            output_call,
                        });
                    }
                    ReportedStatus::Fail => {
                        // A command that has not ended cannot have failed yet.
                        let status = match latest.as_ref().map(|matched| matched.outcome) {
                            Some(CheckOutcome::Running) => CheckStatus::Running,
                            Some(CheckOutcome::Stopped) => CheckStatus::Stopped,
                            _ => CheckStatus::Failed,
                        };
                        let (started_at, ended_at) =
                            latest.as_ref().map_or((None, None), |matched| {
                                (Some(matched.obs.started_at), matched.obs.ended_at)
                            });
                        let output_call = latest
                            .as_ref()
                            .and_then(|matched| matched.obs.call_id.clone());
                        rows.push(CheckRow {
                            status,
                            name,
                            description,
                            detail,
                            detail_is_command: true,
                            started_at,
                            ended_at,
                            no_tests: false,
                            was_failing: false,
                            output_call,
                        });
                    }
                    ReportedStatus::Skip => rows.push(CheckRow {
                        status: CheckStatus::NotRun,
                        name,
                        description,
                        detail,
                        detail_is_command: false,
                        started_at: None,
                        ended_at: None,
                        no_tests: false,
                        was_failing: false,
                        output_call: None,
                    }),
                }
            }

            let mut latest_recognized: Vec<&ObservedCheck> = Vec::new();
            for obs in observed.iter().filter(|o| o.kind.is_some()) {
                if let Some(old) = latest_recognized
                    .iter_mut()
                    .find(|old| old.normalized_cmd == obs.normalized_cmd)
                {
                    if obs.started_at >= old.started_at {
                        *old = obs;
                    }
                } else {
                    latest_recognized.push(obs);
                }
            }
            // Background commands get their row however they ended, so it can change in place.
            for obs in latest_recognized
                .into_iter()
                .filter(|o| o.outcome == CheckOutcome::Failed || o.background_call.is_some())
            {
                let covered_by_fail = entries.iter().any(|(status, tokens, _)| {
                    *status == ReportedStatus::Fail
                        && (tokens_contain(&obs.tokens, tokens)
                            || tokens_contain(tokens, &obs.tokens))
                });
                let covered_by_pass = entries.iter().any(|(status, _, detail)| {
                    *status == ReportedStatus::Pass
                        && latest_matching(observed, detail).is_some_and(|matched| {
                            matched.exact
                                && matched.obs.command == obs.command
                                && matched.obs.started_at == obs.started_at
                        })
                });
                let status = match obs.outcome {
                    CheckOutcome::Failed => CheckStatus::Failed,
                    CheckOutcome::Passed => CheckStatus::Passed,
                    CheckOutcome::Ran => CheckStatus::Ran,
                    CheckOutcome::Running => CheckStatus::Running,
                    CheckOutcome::Stopped => CheckStatus::Stopped,
                };
                // A row the report already shows this command under.
                let shown = status != CheckStatus::Failed
                    && report.iter().any(|check| reports(check, obs, observed));
                if covered_by_fail || covered_by_pass || shown {
                    continue;
                }
                if status == CheckStatus::Failed
                    && observed_fixed(obs, observed, Some(report.as_slice()))
                {
                    continue;
                }
                let no_tests = obs_no_tests(obs, status);
                let was_failing = status == CheckStatus::Passed
                    && observed.iter().any(|failed| {
                        failed.outcome == CheckOutcome::Failed
                            && fixes(obs, failed, observed, Some(report.as_slice()))
                    });
                rows.push(CheckRow {
                    status,
                    name: checks::short_command(&obs.command),
                    description: String::new(),
                    detail: obs.command.clone(),
                    detail_is_command: true,
                    started_at: Some(obs.started_at),
                    ended_at: obs.ended_at,
                    no_tests,
                    was_failing,
                    output_call: obs.call_id.clone(),
                });
            }
        }
    }
    checks::order_rows(&mut rows);
    rows
}

/// Whether a row should say "0 tests ran" for its matched observation.
fn obs_no_tests(obs: &ObservedCheck, status: CheckStatus) -> bool {
    obs.zero_tests && matches!(status, CheckStatus::Ran | CheckStatus::PassedReported)
}

/// Whether the report entry is about this observed command.
fn reports(check: &ReportedCheck, obs: &ObservedCheck, observed: &[ObservedCheck]) -> bool {
    check.status != ReportedStatus::Skip
        && latest_matching(observed, &check.detail)
            .is_some_and(|matched| std::ptr::eq(matched.obs, obs))
}

/// Whether a background command has a row: a check Xade recognizes, or one the report names.
fn has_background_row(report: Option<&[ReportedCheck]>, observed: &[ObservedCheck]) -> bool {
    observed.iter().any(|obs| {
        obs.background_call.is_some()
            && (obs.kind.is_some()
                || report
                    .unwrap_or_default()
                    .iter()
                    .any(|check| reports(check, obs, observed)))
    })
}

fn tokens_contain(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Tokens that identify a check attempt: env, wrappers, redirections and pipes are already
/// stripped from segments; `--no-run` and `-j N` do not change which check it is.
fn identity_tokens(tokens: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for token in tokens {
        if skip {
            skip = false;
            continue;
        }
        if token == "--no-run" {
            continue;
        }
        if matches!(token.as_str(), "-j" | "--jobs") {
            skip = true;
            continue;
        }
        if let Some(rest) = token.strip_prefix("-j") {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
        }
        if let Some(rest) = token.strip_prefix("--jobs=") {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
        }
        out.push(token.clone());
    }
    out
}

fn same_check(a: &[String], b: &[String]) -> bool {
    tokens_contain(a, b) || tokens_contain(b, a)
}

/// The identity tokens of a check attempt's check segments; failed segments when known.
fn check_segments(obs: &ObservedCheck) -> Vec<Vec<String>> {
    let mut all = Vec::new();
    let mut failed = Vec::new();
    for (i, segment) in obs.segments.iter().enumerate() {
        if segment_check(segment).is_none() {
            continue;
        }
        let tokens = identity_tokens(segment);
        if tokens.is_empty() {
            continue;
        }
        if obs.segment_outcomes.get(i) == Some(&CheckOutcome::Failed) {
            failed.push(tokens.clone());
        }
        all.push(tokens);
    }
    if failed.is_empty() {
        all
    } else {
        failed
    }
}

/// Whether a later run of the same check passed, or ran without failure and a matching
/// reported check says it passed.
fn later_passes(
    later: &ObservedCheck,
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) -> bool {
    if later.zero_tests {
        return false;
    }
    match later.outcome {
        CheckOutcome::Passed => true,
        CheckOutcome::Failed | CheckOutcome::Running | CheckOutcome::Stopped => false,
        CheckOutcome::Ran => report.is_some_and(|report| {
            report.iter().any(|check| {
                check.status == ReportedStatus::Pass
                    && latest_matching(observed, &check.detail).is_some_and(|matched| {
                        std::ptr::eq(matched.obs, later) && matched.outcome != CheckOutcome::Failed
                    })
            })
        }),
    }
}

/// Whether `later` is a passing run that fixes the failed run `failed`.
fn fixes(
    later: &ObservedCheck,
    failed: &ObservedCheck,
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) -> bool {
    let failed_segments = check_segments(failed);
    if failed_segments.is_empty() {
        return false;
    }
    later.started_at > failed.started_at
        && later.kind == failed.kind
        && later_passes(later, observed, report)
        && {
            let passed = check_segments(later);
            failed_segments
                .iter()
                .all(|fail| passed.iter().any(|pass| same_check(fail, pass)))
        }
}

/// Whether a failed observed check was fixed by a later passing run of the same check.
fn observed_fixed(
    obs: &ObservedCheck,
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) -> bool {
    observed
        .iter()
        .any(|later| fixes(later, obs, observed, report))
}

fn starts_comment(bytes: &[u8], i: usize) -> bool {
    bytes.get(i) == Some(&b'#')
        && (i == 0
            || bytes[i - 1].is_ascii_whitespace()
            || matches!(bytes[i - 1], b';' | b'|' | b'&' | b'(' | b')' | b'<' | b'>'))
}

/// Everything before an unquoted `#` that starts a word.
fn strip_comment(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if q == b'"' && b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => i += 2,
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'#' if starts_comment(bytes, i) => return &text[..i],
            _ => i += 1,
        }
    }
    text
}

/// Normalized tokens of one shell segment: no redirections, env assignments or launcher prefix.
fn matching_tokens(command: &str) -> Vec<String> {
    let tokens = command_tokens(strip_comment(command));
    if tokens.is_empty() {
        return tokens;
    }
    let start = command_start(&tokens).unwrap_or(0);
    tokens[start..]
        .iter()
        .filter(|word| !is_env_assignment(word))
        .cloned()
        .collect()
}

struct ObservedMatch<'a> {
    obs: &'a ObservedCheck,
    outcome: CheckOutcome,
    /// Whether the outcome belongs to the reported steps and not to others in the same command:
    /// they are all of its steps, or each has its own printed exit code.
    exact: bool,
}

/// Steps that only move around, print or trim output, so they prove nothing about a check.
fn is_neutral_step(segment: &[String]) -> bool {
    matches!(
        segment.first().map(String::as_str),
        Some("cd" | "echo" | "printf" | "pwd" | "cat" | "head" | "tail" | "tee")
    )
}

/// The latest command holding every step of `reported`, in order and next to each other, neutral
/// steps aside. Green needs each of those steps proven.
fn latest_matching<'a>(observed: &'a [ObservedCheck], reported: &str) -> Option<ObservedMatch<'a>> {
    let reported = unwrap_shell(reported);
    let mut steps: Vec<Vec<String>> = split_segments(reported.as_ref())
        .into_iter()
        .map(matching_tokens)
        .filter(|segment| !segment.is_empty())
        .collect();
    let only_neutral = steps.iter().all(|step| is_neutral_step(step));
    if !only_neutral {
        steps.retain(|step| !is_neutral_step(step));
    }
    if steps.is_empty() {
        return None;
    }
    observed
        .iter()
        .filter_map(|obs| {
            let own: Vec<usize> = (0..obs.segments.len())
                .filter(|&i| only_neutral || !is_neutral_step(&obs.segments[i]))
                .collect();
            let found = own.windows(steps.len()).find(|window| {
                window
                    .iter()
                    .zip(&steps)
                    .all(|(&i, step)| obs.segments[i] == *step)
            })?;
            let outcomes = || found.iter().filter_map(|&i| obs.segment_outcomes.get(i));
            let outcome = if outcomes().any(|o| *o == CheckOutcome::Failed) {
                CheckOutcome::Failed
            } else if outcomes().any(|o| *o == CheckOutcome::Running) {
                CheckOutcome::Running
            } else if outcomes().any(|o| *o == CheckOutcome::Stopped) {
                CheckOutcome::Stopped
            } else if outcomes().all(|o| *o == CheckOutcome::Passed) {
                CheckOutcome::Passed
            } else {
                CheckOutcome::Ran
            };
            Some(ObservedMatch {
                obs,
                outcome,
                exact: found.len() == own.len()
                    || found
                        .iter()
                        .all(|&i| obs.segment_exact.get(i).copied().unwrap_or(false)),
            })
        })
        .max_by_key(|matched| matched.obs.started_at)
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

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// The command's shell-like tokens without redirections, joined by spaces.
pub fn normalize_command(command: &str) -> String {
    command_tokens(command).join(" ")
}

/// Shell-like words with redirection operators and their targets removed.
pub(crate) fn command_tokens(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip_target = false;
    for word in shell_words(command) {
        if skip_target {
            skip_target = false;
            continue;
        }
        if is_redirection(&word) {
            if redirection_needs_target(&word) {
                skip_target = true;
            }
            continue;
        }
        out.push(word);
    }
    out
}

fn redirection_body(word: &str) -> &str {
    word.trim_start_matches(|c: char| c.is_ascii_digit())
}

fn is_redirection(word: &str) -> bool {
    let body = redirection_body(word);
    body.starts_with('>') || body.starts_with('<') || body.starts_with("&>")
}

fn redirection_needs_target(word: &str) -> bool {
    matches!(
        redirection_body(word),
        ">" | ">>" | "<" | "<<" | "<<<" | "<>" | ">&" | "<&" | "&>" | "&>>" | ">|"
    )
}

/// Classifies a shell tool invocation as a build/test check. `None` for other tools, commands
/// outside the categories, or a payload without a command.
pub fn classify_check(
    provider: ProviderId,
    tool_name: &str,
    payload_json: &str,
    result_text: &str,
    is_error: bool,
) -> Option<(CheckKind, CheckOutcome, String)> {
    classify_check_structured(
        provider,
        tool_name,
        payload_json,
        result_text,
        is_error,
        None,
    )
}

fn classify_check_structured(
    provider: ProviderId,
    tool_name: &str,
    payload_json: &str,
    result_text: &str,
    is_error: bool,
    structured_json: Option<&str>,
) -> Option<(CheckKind, CheckOutcome, String)> {
    if !xade_runtime::is_shell_tool(tool_name) {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let raw = xade_runtime::shell_command(&payload)?;
    let command = unwrap_shell(raw).into_owned();
    let background = payload
        .get("run_in_background")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let (kind, runner) = detect_command(&command)?;
    if is_error || structured_exit_code(structured_json).is_some_and(|code| code != 0) {
        return Some((kind, CheckOutcome::Failed, command));
    }
    if background || xade_core::is_background_result(structured_json) {
        return Some((kind, CheckOutcome::Ran, command));
    }
    if let Some(outcome) = exit_verdict(provider, &command, result_text, structured_json) {
        return Some((kind, outcome, command));
    }
    let outcome = if has_failure_marker(runner, result_text) {
        CheckOutcome::Failed
    } else if has_success_marker(kind, runner, result_text) {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Ran
    };
    Some((kind, outcome, command))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Runner {
    Cargo,
    Pytest,
    JsTest,
    Go,
    Unknown,
}

const DENIED_PROGRAMS: &[&str] = &[
    "rg", "grep", "echo", "cat", "sed", "git", "printf", "awk", "perl", "find", "ls", "head",
    "tail", "tee", "cut", "sort", "tr", "xargs",
];

/// Whether a shell segment is a real command, not text in arguments of grep, sed or git
/// (except an explicit `git diff --check`).
fn is_command_segment(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    if trimmed.starts_with('\'')
        || trimmed.starts_with('"')
        || trimmed.starts_with("$'")
        || trimmed.starts_with("$\"")
    {
        return false;
    }
    let words = shell_words(raw);
    let Some(start) = command_start(&words) else {
        return false;
    };
    let Some(program_word) = words.get(start) else {
        return false;
    };
    let program = program_name(program_word);
    if DENIED_PROGRAMS
        .iter()
        .any(|denied| program.eq_ignore_ascii_case(denied))
    {
        return program.eq_ignore_ascii_case("git")
            && words.get(start + 1).is_some_and(|word| word == "diff")
            && words.iter().skip(start + 2).any(|word| word == "--check");
    }
    true
}

/// Splits a shell command on `&&`, `||`, `;`, `|` and newlines, keeping quoted text together
/// and dropping heredoc bodies and their delimiters.
fn split_segments(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' {
                i = (i + 2).min(bytes.len());
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'#' if starts_comment(bytes, i) => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'\\' => i = (i + 2).min(bytes.len()),
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'<' if bytes.get(i + 1) == Some(&b'<') && bytes.get(i + 2) != Some(&b'<') => {
                let mut j = i + 2;
                let strip_tabs = bytes.get(j) == Some(&b'-');
                if strip_tabs {
                    j += 1;
                }
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                let mut delim = String::new();
                let mut dq: Option<u8> = None;
                while j < bytes.len() {
                    let c = bytes[j];
                    if let Some(q) = dq {
                        if c == q {
                            dq = None;
                            j += 1;
                        } else if c == b'\\' && q == b'"' && j + 1 < bytes.len() {
                            delim.push(bytes[j + 1] as char);
                            j += 2;
                        } else {
                            delim.push(c as char);
                            j += 1;
                        }
                        continue;
                    }
                    match c {
                        b'\'' | b'"' => {
                            dq = Some(c);
                            j += 1;
                        }
                        b'\\' if j + 1 < bytes.len() => {
                            delim.push(bytes[j + 1] as char);
                            j += 2;
                        }
                        b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|' | b')' | b'<' | b'>' => {
                            break
                        }
                        _ => {
                            delim.push(c as char);
                            j += 1;
                        }
                    }
                }
                if delim.is_empty() {
                    i += 2;
                } else {
                    heredocs.push((delim, strip_tabs));
                    i = j;
                }
            }
            b'&' if bytes.get(i + 1) == Some(&b'&') => {
                out.push(&command[start..i]);
                i += 2;
                start = i;
            }
            b'|' => {
                out.push(&command[start..i]);
                i += if bytes.get(i + 1) == Some(&b'|') {
                    2
                } else {
                    1
                };
                start = i;
            }
            b';' | b'\n' | b'\r' => {
                out.push(&command[start..i]);
                i += 1;
                if b == b'\r' && bytes.get(i) == Some(&b'\n') {
                    i += 1;
                }
                start = i;
                if !heredocs.is_empty() {
                    let mut pos = i;
                    while !heredocs.is_empty() {
                        let (delim, strip_tabs) = heredocs.remove(0);
                        while pos < bytes.len() {
                            let line_end = bytes[pos..]
                                .iter()
                                .position(|&c| c == b'\n')
                                .map_or(bytes.len(), |p| pos + p);
                            let line = &command[pos..line_end];
                            let line = line.strip_suffix('\r').unwrap_or(line);
                            let cmp = if strip_tabs {
                                line.trim_start_matches('\t')
                            } else {
                                line
                            };
                            pos = if line_end < bytes.len() {
                                line_end + 1
                            } else {
                                bytes.len()
                            };
                            if cmp == delim {
                                break;
                            }
                        }
                    }
                    i = pos;
                    start = pos;
                }
            }
            _ => i += 1,
        }
    }
    out.push(&command[start..]);
    out.into_iter().filter(|s| !s.trim().is_empty()).collect()
}

/// Shell-like word splitting of one segment, stripping quotes and handling escapes.
pub(crate) fn shell_words(segment: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut chars = segment.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
                has = true;
            } else if c == '\\' && q == '"' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                    has = true;
                }
            } else {
                cur.push(c);
                has = true;
            }
        } else {
            match c {
                '\'' | '"' => {
                    quote = Some(c);
                    has = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                        has = true;
                    }
                }
                '(' | ')' => {
                    if has {
                        words.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                c if c.is_whitespace() => {
                    if has {
                        words.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                _ => {
                    cur.push(c);
                    has = true;
                }
            }
        }
    }
    if has {
        words.push(cur);
    }
    words
}

fn program_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

pub(crate) fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where the actual command starts after assignments (`PATH=...`) and launcher prefixes
/// (`timeout`, `env`, `systemd-run ... --`, `npx`).
pub(crate) fn command_start(words: &[String]) -> Option<usize> {
    let mut i = 0;
    loop {
        while i < words.len() && is_env_assignment(&words[i]) {
            i += 1;
        }
        let word = words.get(i)?;
        let program = program_name(word);
        if matches!(program, "do" | "then" | "{" | "}" | "(" | ")") {
            i += 1;
            continue;
        }
        if program == "time" {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("timeout") {
            i += 1;
            while i < words.len() {
                match words[i].as_str() {
                    "-k" | "--kill-after" | "-s" | "--signal" => {
                        i = (i + 2).min(words.len());
                    }
                    word if word.starts_with('-') => i += 1,
                    _ => break,
                }
            }
            if i < words.len() {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("env") {
            i += 1;
            while i < words.len() && (words[i].starts_with('-') || is_env_assignment(&words[i])) {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("exec") {
            i += 1;
            continue;
        }
        if ["npx", "bunx", "pnpx"]
            .iter()
            .any(|name| program.eq_ignore_ascii_case(name))
        {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if (program.eq_ignore_ascii_case("pnpm")
            && words
                .get(i + 1)
                .is_some_and(|word| matches!(word.as_str(), "exec" | "dlx")))
            || (program.eq_ignore_ascii_case("yarn")
                && words.get(i + 1).is_some_and(|word| word == "dlx"))
        {
            i += 2;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("uv") && words.get(i + 1).is_some_and(|word| word == "run")
        {
            i += 2;
            while i < words.len() && words[i].starts_with('-') {
                let flag = words[i].as_str();
                i += 1;
                if matches!(
                    flag,
                    "--with" | "--python" | "-p" | "--extra" | "--group" | "--package"
                ) && i < words.len()
                {
                    i += 1;
                }
            }
            continue;
        }
        if (program.eq_ignore_ascii_case("poetry")
            && words.get(i + 1).is_some_and(|word| word == "run"))
            || (program.eq_ignore_ascii_case("bundle")
                && words.get(i + 1).is_some_and(|word| word == "exec"))
        {
            i += 2;
            while i < words.len() && words[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("nix")
            && words.get(i + 1).is_some_and(|word| word == "develop")
        {
            i += 2;
            while i < words.len() && !matches!(words[i].as_str(), "-c" | "--command") {
                i += 1;
            }
            if i < words.len() {
                i += 1;
            }
            continue;
        }
        if program.eq_ignore_ascii_case("systemd-run") {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                let flag = words[i].as_str();
                i += 1;
                if flag == "--" {
                    break;
                }
                if matches!(
                    flag,
                    "-E" | "-p" | "-u" | "--setenv" | "--property" | "--unit"
                ) && i < words.len()
                {
                    i += 1;
                }
            }
            continue;
        }
        return Some(i);
    }
}

fn detected_segment(command: &str) -> Option<(&str, (CheckKind, Runner))> {
    let mut first = None;
    let mut tests = None;
    for segment in split_segments(command) {
        let Some(found) = segment_detect(segment) else {
            continue;
        };
        if found.0 == CheckKind::Tests && tests.is_none() {
            tests = Some((segment, found));
        }
        if first.is_none() {
            first = Some((segment, found));
        }
    }
    tests.or(first)
}

fn detect_command(command: &str) -> Option<(CheckKind, Runner)> {
    detected_segment(command).map(|(_, found)| found)
}

/// The shell segment holding the detected check, for row names.
pub(crate) fn detected_check_segment(command: &str) -> Option<&str> {
    detected_segment(command).map(|(segment, _)| segment)
}

/// The check kind and runner of one shell segment, if it is a build/test command.
fn segment_detect(segment: &str) -> Option<(CheckKind, Runner)> {
    let segment = strip_comment(segment);
    let trimmed = segment.trim_start();
    if trimmed.starts_with('\'')
        || trimmed.starts_with('"')
        || trimmed.starts_with("$'")
        || trimmed.starts_with("$\"")
    {
        return None;
    }
    let words = shell_words(segment);
    let start = command_start(&words)?;
    let program_word = words.get(start)?;
    let program = program_name(program_word);
    if DENIED_PROGRAMS
        .iter()
        .any(|denied| program.eq_ignore_ascii_case(denied))
    {
        return None;
    }
    segment_check(&words[start..])
}

fn segment_check(words: &[String]) -> Option<(CheckKind, Runner)> {
    if words
        .iter()
        .any(|word| matches!(word.as_str(), "--version" | "--help"))
    {
        return None;
    }
    let at = |i: usize| words.get(i).map(String::as_str);
    let is = |i: usize, word: &str| at(i).is_some_and(|t| t.eq_ignore_ascii_case(word));
    let has = |name: &str| words.iter().skip(1).any(|word| word == name);
    let has_any = |names: &[&str]| names.iter().any(|name| has(name));
    let script_kind = |index: usize| match at(index)?.to_ascii_lowercase().as_str() {
        "test" | "e2e" => Some(CheckKind::Tests),
        "build" | "lint" | "typecheck" | "check" | "format:check" => Some(CheckKind::Build),
        _ => None,
    };
    let program = program_name(at(0)?);
    if program.eq_ignore_ascii_case("cargo") {
        let mut j = 1;
        while at(j).is_some_and(|word| word.starts_with('+')) {
            j += 1;
        }
        if is(j, "test") {
            return Some((CheckKind::Tests, Runner::Cargo));
        }
        if is(j, "nextest") && is(j + 1, "run") {
            return Some((CheckKind::Tests, Runner::Cargo));
        }
        if ["build", "check", "clippy"]
            .into_iter()
            .any(|word| is(j, word))
        {
            return Some((CheckKind::Build, Runner::Cargo));
        }
        if is(j, "fmt") && has("--check") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("pytest") {
        return Some((CheckKind::Tests, Runner::Pytest));
    } else if program.eq_ignore_ascii_case("jest") || program.eq_ignore_ascii_case("vitest") {
        return Some((CheckKind::Tests, Runner::JsTest));
    } else if program.starts_with("python") && is(1, "-m") {
        if is(2, "pytest") {
            return Some((CheckKind::Tests, Runner::Pytest));
        }
        if is(2, "jest") || is(2, "vitest") {
            return Some((CheckKind::Tests, Runner::JsTest));
        }
        if is(2, "unittest") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if words.len() > 2 {
            return segment_check(&words[2..]);
        }
    } else if program.eq_ignore_ascii_case("unittest") {
        return Some((CheckKind::Tests, Runner::Unknown));
    } else if ["npm", "pnpm", "yarn", "bun"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        let lower = program.to_ascii_lowercase();
        if is(1, "run") {
            if let Some(kind) = script_kind(2) {
                return Some((kind, Runner::Unknown));
            }
        } else if (lower == "bun" || lower == "npm") && is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        } else if lower == "pnpm" || lower == "yarn" {
            if let Some(kind) = script_kind(1) {
                return Some((kind, Runner::Unknown));
            }
        }
    } else if ["rspec", "phpunit", "playwright", "cypress"]
        .into_iter()
        .any(|word| program.eq_ignore_ascii_case(word))
        || (program.eq_ignore_ascii_case("gh")
            // Without `--exit-status`, `gh run watch` exits 0 for a failed run.
            && ((is(1, "run") && is(2, "watch") && words.iter().any(|w| w == "--exit-status"))
                || (is(1, "pr") && is(2, "checks"))))
    {
        return Some((CheckKind::Tests, Runner::Unknown));
    } else if program.eq_ignore_ascii_case("go") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Go));
        }
        if is(1, "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("deno") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if ["check", "lint"].into_iter().any(|word| is(1, word)) || (is(1, "fmt") && has("--check"))
        {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("eslint") {
        if !has("--fix") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("biome") {
        if ["check", "lint", "ci"].into_iter().any(|word| is(1, word))
            && !has_any(&["--write", "--fix", "--apply", "--apply-unsafe"])
        {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("prettier") {
        if (has("--check") || has("-c")) && !has_any(&["--write", "-w"]) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("ruff") {
        if is(1, "check") && !has("--fix") && !has("--exit-zero") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
        if is(1, "format") && (has("--check") || has("--diff")) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["mypy", "pyright"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        return Some((CheckKind::Build, Runner::Unknown));
    } else if program.eq_ignore_ascii_case("golangci-lint") {
        if is(1, "run") && !has("--fix") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("rubocop") {
        if !has_any(&["-a", "-A", "--autocorrect", "--autocorrect-all"]) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["dotnet", "bazel", "swift"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if is(1, "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("mix") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("zig") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if is(1, "build") {
            let kind = if words.iter().skip(2).any(|word| word == "test") {
                CheckKind::Tests
            } else {
                CheckKind::Build
            };
            return Some((kind, Runner::Unknown));
        }
    } else if ["mvn", "mvnw"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        if words
            .iter()
            .skip(1)
            .any(|word| matches!(word.as_str(), "test" | "verify"))
        {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if words
            .iter()
            .skip(1)
            .any(|word| matches!(word.as_str(), "package" | "compile"))
        {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["gradle", "gradlew"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        if words
            .iter()
            .skip(1)
            .any(|word| matches!(word.as_str(), "test" | "check"))
        {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if words.iter().skip(1).any(|word| word == "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if program.eq_ignore_ascii_case("just") {
        if let Some(recipe) = words.iter().skip(1).find(|word| !word.starts_with('-')) {
            let recipe = recipe.to_ascii_lowercase();
            if matches!(recipe.as_str(), "test" | "e2e") {
                return Some((CheckKind::Tests, Runner::Unknown));
            }
            if matches!(
                recipe.as_str(),
                "lint" | "check" | "build" | "typecheck" | "fmt-check"
            ) {
                return Some((CheckKind::Build, Runner::Unknown));
            }
        }
    } else if ["tsc", "make", "rustc", "xcodebuild"]
        .into_iter()
        .any(|word| program.eq_ignore_ascii_case(word))
        || (program.eq_ignore_ascii_case("cmake") && is(1, "--build"))
    {
        return Some((CheckKind::Build, Runner::Unknown));
    }
    None
}

fn nonzero_failed_in_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    let needle = b"failed";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] != needle {
            i += 1;
            continue;
        }
        let after = i + needle.len();
        // `failed:` is prose (`kill: ... failed: No such process`), not a count.
        let mut after_spaces = after;
        while after_spaces < bytes.len() && matches!(bytes[after_spaces], b' ' | b'\t') {
            after_spaces += 1;
        }
        if bytes.get(after) == Some(&b':') || bytes.get(after_spaces) == Some(&b':') {
            i = after;
            continue;
        }
        // If `failed` is followed by a number (`failed 2`, `failed=0`), that number belongs to it.
        let mut j = after_spaces;
        if bytes.get(j) == Some(&b'=') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].is_ascii_digit() {
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let count = std::str::from_utf8(&bytes[start..j])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
            i = after;
            continue;
        }
        // Otherwise use the number before `failed` (`10 failed`, `0 failed`).
        let mut j = i;
        while j > 0 && matches!(bytes[j - 1], b' ' | b'\t') {
            j -= 1;
        }
        let end = j;
        while j > 0 && bytes[j - 1].is_ascii_digit() {
            j -= 1;
        }
        if j < end {
            let count = std::str::from_utf8(&bytes[j..end])
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if count > 0 {
                return true;
            }
        }
        i = after;
    }
    false
}

fn nonzero_failed(text: &str) -> bool {
    text.lines().any(nonzero_failed_in_line)
}

fn line_has_nonzero_failed(text: &str, prefix: &str) -> bool {
    text.lines()
        .any(|line| line.contains(prefix) && nonzero_failed_in_line(line))
}

fn has_uppercase_failed(text: &str) -> bool {
    text.split_whitespace()
        .any(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric()) == "FAILED")
}

fn has_error_line(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("error:") || line.starts_with("error[")
    })
}

fn has_failure_marker(runner: Runner, text: &str) -> bool {
    match runner {
        Runner::Cargo => {
            has_error_line(text)
                || text.contains("test result: FAILED")
                || has_uppercase_failed(text)
                || text.contains("could not compile")
                || text.contains("error: could not compile")
                || text.contains("error: test failed")
                || text.contains("error[E")
                || text.contains("error: aborting due to")
                || nonzero_failed(text)
        }
        Runner::Pytest => {
            text.contains("=== FAILURES ===")
                || text.contains("FAILED ")
                || has_uppercase_failed(text)
                || nonzero_failed(text)
        }
        Runner::JsTest => {
            text.contains("FAIL ")
                || line_has_nonzero_failed(text, "Test Files")
                || line_has_nonzero_failed(text, "Tests:")
        }
        Runner::Go | Runner::Unknown => false,
    }
}

fn has_success_marker(kind: CheckKind, runner: Runner, text: &str) -> bool {
    match runner {
        Runner::Cargo => match kind {
            CheckKind::Build => text.contains("Finished "),
            CheckKind::Tests => {
                text.contains("test result: ok.")
                    && !nonzero_failed(text)
                    && !text.contains("panicked at")
            }
        },
        Runner::Pytest => text.contains(" passed") && !nonzero_failed(text),
        Runner::JsTest => {
            !nonzero_failed(text)
                && (line_has(text, "Test Files", " passed") || line_has(text, "Tests:", " passed"))
        }
        Runner::Go | Runner::Unknown => false,
    }
}

fn ran_zero_tests(runner: Runner, output: &str) -> bool {
    match runner {
        Runner::Cargo => {
            let mut lines = 0usize;
            let mut passed = 0u64;
            for line in output.lines().filter(|line| line.contains("test result:")) {
                lines += 1;
                let tail = line
                    .split_once("test result:")
                    .map_or(line, |(_, tail)| tail);
                let Some(count) = tail.split_once(" passed").and_then(|(before, _)| {
                    let digits: String = before
                        .trim_end()
                        .chars()
                        .rev()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    (!digits.is_empty())
                        .then(|| digits.parse::<u64>().ok())
                        .flatten()
                }) else {
                    return false;
                };
                passed += count;
            }
            lines > 0 && passed == 0
        }
        Runner::Go => {
            let mut zero = false;
            for line in output.lines() {
                if line.contains("[no tests to run]") || line.contains("[no test files]") {
                    zero = true;
                }
                if line.starts_with("ok") && !line.contains("[no tests to run]") {
                    return false;
                }
            }
            zero
        }
        Runner::Pytest | Runner::JsTest | Runner::Unknown => false,
    }
}

fn line_has(text: &str, prefix: &str, needle: &str) -> bool {
    text.lines()
        .any(|line| line.contains(prefix) && line.contains(needle))
}

/// The unquoted operators joining a command's steps. Redirections (`2>&1`, `&>`, `&>>`, `<&`)
/// join nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Joins {
    pipe: bool,
    or: bool,
    sequence: bool,
    background: bool,
}

fn joins(command: &str) -> Joins {
    let bytes = command.trim().as_bytes();
    let mut out = Joins::default();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if q == b'"' && b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'#' if starts_comment(bytes, i) => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'\\' => i += 2,
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'|' => {
                if bytes.get(i + 1) == Some(&b'|') {
                    out.or = true;
                    i += 2;
                } else {
                    out.pipe = true;
                    i += if bytes.get(i + 1) == Some(&b'&') {
                        2
                    } else {
                        1
                    };
                }
            }
            b'>' if bytes.get(i + 1) == Some(&b'|') => {
                out.pipe = true;
                i += 2;
            }
            b';' | b'\n' | b'\r' => {
                out.sequence = true;
                i += 1;
            }
            b'&' => {
                if bytes.get(i + 1) == Some(&b'&') {
                    i += 2;
                } else if bytes.get(i + 1) == Some(&b'>') {
                    i += if bytes.get(i + 2) == Some(&b'>') {
                        3
                    } else {
                        2
                    };
                } else if i > 0 && matches!(bytes[i - 1], b'>' | b'<') {
                    i += 1;
                } else {
                    out.background = true;
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    if quote.is_some() {
        out.sequence = true;
    }
    out
}

/// The script of a command that is only `bash -c '<script>'`; any other command unchanged.
fn unwrap_shell(command: &str) -> Cow<'_, str> {
    let j = joins(command);
    if j.pipe || j.or || j.sequence || j.background {
        return Cow::Borrowed(command);
    }
    let tokens = command_tokens(command);
    if tokens.len() != 3 {
        return Cow::Borrowed(command);
    }
    if !["bash", "sh", "zsh"]
        .iter()
        .any(|shell| program_name(&tokens[0]).eq_ignore_ascii_case(shell))
    {
        return Cow::Borrowed(command);
    }
    if !matches!(tokens[1].as_str(), "-c" | "-lc") {
        return Cow::Borrowed(command);
    }
    if tokens[2].contains('$') || tokens[2].contains('`') {
        return Cow::Borrowed(command);
    }
    Cow::Owned(tokens[2].clone())
}

fn step_hides_exit(step: &str) -> bool {
    let words = shell_words(step);
    let Some(start) = command_start(&words) else {
        return false;
    };
    let Some(program_word) = words.get(start) else {
        return false;
    };
    if program_word == "!" {
        return true;
    }
    let program = program_name(program_word);
    if ["eval", "ssh", "cmd", "powershell", "pwsh"]
        .iter()
        .any(|name| program.eq_ignore_ascii_case(name))
    {
        return true;
    }
    for (i, word) in words.iter().enumerate() {
        let name = program_name(word);
        if ["bash", "sh", "zsh", "dash", "fish"]
            .iter()
            .any(|shell| name.eq_ignore_ascii_case(shell))
            && words[i + 1..].iter().any(|later| {
                later.starts_with('-')
                    && !later.starts_with("--")
                    && later.len() > 1
                    && later[1..].chars().any(|c| c == 'c')
            })
        {
            return true;
        }
    }
    false
}

/// Whether the command's one recognized check is its last step, reached by `;`, `&&` or newlines,
/// so the command's exit code is that check's.
fn ends_in_its_only_check(command: &str) -> bool {
    let j = joins(command);
    if j.pipe || j.or || j.background {
        return false;
    }
    match split_segments(command).split_last() {
        Some((last, earlier)) => {
            segment_detect(last).is_some()
                && earlier.iter().all(|step| segment_detect(step).is_none())
        }
        None => false,
    }
}

/// No pipe, `||`, semicolon, lone ampersand, newline or exit-hiding step; `&&` is allowed.
fn unmasked(command: &str) -> bool {
    let j = joins(command);
    if j.pipe || j.or || j.sequence || j.background {
        return false;
    }
    split_segments(command)
        .into_iter()
        .all(|step| !step_hides_exit(step))
}

/// The nearest existing ancestor directory's mtime, clamped to `arrival`; `arrival` when no
/// ancestor can be stat'd. Deleting a file or directory updates its parent's mtime.
fn ancestor_edit_time(path: &Path, arrival: OffsetDateTime) -> OffsetDateTime {
    let mut ancestor = path.parent();
    while let Some(dir) = ancestor {
        if let Ok(m) = std::fs::metadata(dir) {
            if let Ok(modified) = m.modified() {
                return OffsetDateTime::from(modified).min(arrival);
            }
        }
        ancestor = dir.parent();
    }
    arrival
}

/// A workspace's newest edits; lockfiles apart, because running a check may rewrite them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LastEdit {
    pub files: Option<OffsetDateTime>,
    pub locks: Option<OffsetDateTime>,
}

impl LastEdit {
    pub fn newest(&self) -> Option<OffsetDateTime> {
        later(self.files, self.locks)
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            files: later(self.files, other.files),
            locks: later(self.locks, other.locks),
        }
    }
}

fn later(a: Option<OffsetDateTime>, b: Option<OffsetDateTime>) -> Option<OffsetDateTime> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

fn is_lockfile(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(
            "Cargo.lock"
                | "package-lock.json"
                | "npm-shrinkwrap.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "bun.lock"
                | "bun.lockb"
                | "deno.lock"
                | "uv.lock"
                | "poetry.lock"
                | "Gemfile.lock"
                | "composer.lock"
                | "mix.lock"
                | "go.sum"
        )
    )
}

/// `(path, deleted)` pairs of a finished turn's files. Non-deleted files use their newest mtime;
/// a deleted file or one removed since uses its nearest existing ancestor's mtime, clamped to
/// `arrival` (falling back to `arrival` when no ancestor can be stat'd). Existing lockfiles go
/// to `locks`; everything else goes to `files`.
pub fn newest_edit_time(files: &[(PathBuf, bool)], arrival: OffsetDateTime) -> LastEdit {
    if files.is_empty() {
        return LastEdit {
            files: Some(arrival),
            locks: None,
        };
    }
    let mut out = LastEdit::default();
    for (path, deleted) in files {
        if !*deleted {
            if let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) {
                let at = OffsetDateTime::from(modified);
                if is_lockfile(path) {
                    out.locks = later(out.locks, Some(at));
                } else {
                    out.files = later(out.files, Some(at));
                }
                continue;
            }
        }
        out.files = later(out.files, Some(ancestor_edit_time(path, arrival)));
    }
    out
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
/// The checker's shield, drawn as wide as a CLI's mark once outlined.
const CHECKER_GLYPH: f32 = 18.0;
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
    files_visual: &str,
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
    label: String,
    tooltip: String,
}

fn closed_items(rows: &[CheckRow], statuses: &[CheckStatus]) -> Vec<ClosedItem> {
    let t = &crate::i18n::t().chat;
    let mut groups = std::collections::BTreeMap::<ClosedState, Vec<&CheckRow>>::new();
    for (row, status) in rows.iter().zip(statuses) {
        groups.entry(closed_state(*status)).or_default().push(row);
    }
    groups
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
            let tooltip = group
                .iter()
                .map(|row| match checks::duration_tooltip(row) {
                    Some(duration) => format!("{}\n{duration}", row.name),
                    None => row.name.clone(),
                })
                .collect::<Vec<_>>()
                .join("\n");
            ClosedItem {
                status: closed_state_status(state),
                label: word(group.len()),
                tooltip,
            }
        })
        .collect()
}

/// A count's width: its mark, or the loading ring while running, and its text.
fn closed_item_width(ui: &egui::Ui, item: &ClosedItem) -> f32 {
    let mark = if item.status == CheckStatus::Running {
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

    let mark = if item.status == CheckStatus::Running {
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
    let painter = ui.painter().with_clip_rect(rect);
    let galley = painter.layout_no_wrap(label, body_font(ui), theme::text());
    let pos = egui::pos2(
        rect.left() + mark + CHECK_DOT_GAP,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(pos, galley, theme::text());
}

/// The closed row's counts, each in full, scrolling sideways in `rect` when they do not fit. A
/// plain wheel still scrolls the chat. Returns where the scroll bar is, if there is one.
fn show_closed_items(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    card: Uuid,
    items: &[ClosedItem],
) -> Option<egui::Rect> {
    const BAR: f32 = 6.0;
    // A pixel each side, for the smoothed edge of the first mark.
    let area = rect.expand2(egui::vec2(1.0, 0.0));
    let width = closed_items_width(ui, items) + 2.0;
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
    let group_w = size.x * 3.0;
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
    let focused = zoom.has_focus() || point.has_focus() || open.has_focus();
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
    let right = layout_right(
        ui,
        wide,
        added,
        removed,
        &(crate::i18n::t().chat.result_files)(view.files.len()),
        changes_summary::review_icon_width(ui, view.review, view.reviewers),
    );
    (closed_items_width(ui, &closed_items(&view.data.checks, &statuses))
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
    let full_files = (t.result_files)(files_count);
    let number_only = files_count.to_string();
    let row_width = ui.available_width().max(1.0);
    let (row_rect, row_resp) = ui.allocate_exact_size(
        egui::vec2(row_width, changes_summary::CARD_ROW_HEIGHT),
        egui::Sense::hover(),
    );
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
    let mut layout = layout_right(ui, inner, added, removed, &files_visual, review_width);
    if files_visual == full_files
        && layout.left_edge - changes_summary::CARD_GAP < inner.left() + 24.0
    {
        files_visual = number_only;
        layout = layout_right(ui, inner, added, removed, &files_visual, review_width);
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
        let items = closed_items(&view.data.checks, &statuses);
        scroll_bar_rect = show_closed_items(ui, left_rect, view.id, &items);
    }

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
            || layout.review.is_some_and(|r| r.contains(pos))
            || layout.arrow.contains(pos)
            || scroll_bar_rect.is_some_and(|r| r.contains(pos))
    });
    if row_resp.contains_pointer() && !over_other {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let row_clicked = row_resp.contains_pointer() && primary_clicked && !over_other;
    if arrow_clicked || row_clicked {
        *open = !*open;
        changes_summary::set_expanded(ui.ctx(), view.id, *open);
    }
    if *open {
        ui.painter().hline(
            row_rect.x_range(),
            row_rect.bottom(),
            egui::Stroke::new(1.0, divider_color()),
        );
    }

    if *open {
        let rows = &view.data.checks;
        let has_checks = !rows.is_empty() || view.data.checks_cut > 0;
        let has_files = !view.files.is_empty();
        if has_checks || has_files {
            egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: changes_summary::CARD_ROW_PAD as i8,
                    right: changes_summary::CARD_ROW_PAD as i8,
                    top: changes_summary::CARD_EXPANDED_TOP as i8,
                    bottom: changes_summary::CARD_EXPANDED_BOTTOM as i8,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if has_checks {
                        match checks::show_expanded_rows(
                            ui,
                            rows,
                            view.data.checks_cut,
                            view.workspace_last_edit,
                            view.app_started_at,
                            view.current,
                            view.busy,
                        ) {
                            Some(checks::ExpandedClick::FixFailed) => {
                                let failed: Vec<&CheckRow> = rows
                                    .iter()
                                    .filter(|row| {
                                        row.shown_status(
                                            view.workspace_last_edit,
                                            view.app_started_at,
                                        ) == CheckStatus::Failed
                                    })
                                    .collect();
                                out.action = Some(ResultCardAction::FixFailed(
                                    checks::fix_failed_prompt(&failed),
                                ));
                            }
                            Some(checks::ExpandedClick::OpenOutput(call_id)) => {
                                out.action = Some(ResultCardAction::OpenOutput(call_id));
                            }
                            None => {}
                        }
                    }
                    if has_checks && has_files {
                        let y = ui.cursor().top() + CHECKS_FILES_DIVIDER / 2.0;
                        ui.painter().hline(
                            ui.max_rect().x_range(),
                            y,
                            egui::Stroke::new(1.0, divider_color()),
                        );
                        ui.add_space(CHECKS_FILES_DIVIDER);
                    }
                    if has_files {
                        out.card.file =
                            changes_summary::file_rows(ui, view.id, view.cwd, view.files);
                    }
                });
        }
    }
    out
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
    checks::paint_shield(ui, rect, CHECKER_GLYPH, on);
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

    /// A real turn: a failing test reproduced, fixed in one compound command that prints its own
    /// summary, then a batch of three calls where the first one reformats the file.
    #[test]
    fn a_reproduced_failure_fixed_in_the_same_turn_ends_without_false_alarms() {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
        let mut turn = vec![msg(Role::User, "reproduce and fix", None, None)];
        let add = |id: &str, command: &str, output: &str, called: i64, done: i64| {
            let payload = serde_json::json!({"command": command}).to_string();
            let mut call = msg(Role::ToolCall, "", Some(("Bash", id)), Some(&payload));
            call.created_at = base + Duration::seconds(called);
            let mut res = msg(Role::ToolResult, output, Some(("Bash", id)), None);
            res.created_at = base + Duration::seconds(done);
            (call, res)
        };
        let (call, res) = add(
            "c0",
            "cargo test --locked -p xade-claude --test fake an_unwritable 2>&1 | grep -E \"^test |panicked\"; git grep -n '\"/bin/true\"'",
            "test an_unwritable ... FAILED\nthread 'an_unwritable' panicked at crates/claude/tests/fake.rs:118:14:\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\ncrates/claude/tests/fake.rs:117: /bin/true",
            0,
            5,
        );
        turn.extend([call, res]);
        let (call, res) = add(
            "c1",
            "cd /w && L=/tmp/s\nsed -i '' '117s|/bin/true|/usr/bin/true|' crates/claude/tests/fake.rs\ncargo fmt --all --check; echo \"fmt=$?\"\ncargo clippy --locked --workspace --all-targets -- -D warnings > $L/clippy.log 2>&1; echo \"clippy=$?\"\ncargo test --locked --workspace --no-fail-fast > $L/test.log 2>&1; echo \"test=$?\"\nawk '/^test result:/{p+=$4} END{print \"passed=\"p\" failed=\"f}' $L/test.log\ngit status --short",
            "Diff in /w/crates/claude/tests/fake.rs:113:\n-    let handle =\n+    let handle = xade_core::instructions::with_root(&blocked, || {\nfmt=1\nclippy=0\ntest=0\npassed=2997 failed=0\n M crates/claude/tests/fake.rs",
            10,
            100,
        );
        turn.extend([call, res]);
        // One batch: every call is written before the first one runs.
        let batch = [
            ("c2", "cargo fmt --all", "", 102),
            ("c3", "cargo fmt --all --check", "", 103),
            (
                "c4",
                "cargo test --locked -p xade-claude --test fake",
                "running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored",
                110,
            ),
        ];
        let mut results = Vec::new();
        for (id, command, output, done) in batch {
            let (call, res) = add(id, command, output, 101, done);
            turn.push(call);
            results.push(res);
        }
        turn.extend(results);
        let report = "pass | format | Code formatted | cargo fmt --all --check\npass | clippy | No warnings | cargo clippy --locked --workspace --all-targets -- -D warnings\npass | workspace tests | 2997 passed | cargo test --locked --workspace --no-fail-fast";
        let mut reply = msg(
            Role::Assistant,
            &format!("Fixed.\n\n```checks\n{report}\n```"),
            None,
            None,
        );
        reply.created_at = base + Duration::seconds(120);
        turn.push(reply);

        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        // `cargo fmt --all` rewrote the file while the batch ran.
        let edited = Some(LastEdit {
            files: Some(base + Duration::seconds(102)),
            locks: None,
        });
        let shown =
            |name: &str| row_named(&data, name).shown_status(edited, OffsetDateTime::UNIX_EPOCH);
        let failed: Vec<_> = data
            .checks
            .iter()
            .filter(|row| row.status == CheckStatus::Failed)
            .map(|row| row.name.clone())
            .collect();
        assert!(
            failed.is_empty(),
            "the reproduced failure was fixed: {failed:?}"
        );
        assert_eq!(
            shown("format"),
            CheckStatus::Passed,
            "it ran after the reformat"
        );
        assert_eq!(
            shown("clippy"),
            CheckStatus::OutOfDate,
            "passed, then the reformat changed the file"
        );
        assert_eq!(shown("workspace tests"), CheckStatus::OutOfDate);
    }

    fn row_named<'a>(data: &'a TurnResultData, name: &str) -> &'a CheckRow {
        data.checks
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("no row {name}: {:?}", data.checks))
    }

    #[test]
    fn classifies_the_command_table_and_marks_outcomes() {
        let cases = [
            (
                "Bash",
                r#"{"command":"cargo test"}"#,
                "test result: ok. 3 passed; 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo build --release"}"#,
                "    Finished `release`",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo check"}"#,
                "error[E0308]: mismatched types",
                true,
                CheckKind::Build,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Ran,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "test result: FAILED. 1 passed; 1 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "anything",
                true,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test","run_in_background":true}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Ran,
            ),
            (
                "Bash",
                r#"{"command":"npm test"}"#,
                "Tests: 3 passed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"pnpm build"}"#,
                "done",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"vitest"}"#,
                "Test Files 1 failed",
                true,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"pytest"}"#,
                "1 passed in 0.1s",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"pytest"}"#,
                "=== FAILURES ===\nFAILED t.py::x",
                true,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"go test ./..."}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"go build ./..."}"#,
                "error: aborting",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"tsc --noEmit"}"#,
                "",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"make"}"#,
                "",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"python -m unittest"}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "    Finished `test` profile [unoptimized]\nerror: test failed, to rerun pass `--lib`",
                false,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | head"}"#,
                "    Finished `test` profile [unoptimized]",
                false,
                CheckKind::Tests,
                CheckOutcome::Ran,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "test result: ok. 5 passed; 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "ok\nFAILED",
                false,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"cargo build | tail"}"#,
                "    Finished `dev` profile [unoptimized]",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"pytest | tail"}"#,
                "10 failed, 2 passed",
                false,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"systemd-run --user --scope -q -- cargo test | tail"}"#,
                "test result: ok.",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"systemd-run --user --scope -q -E PATH -- cargo test"}"#,
                "test result: ok.",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"systemd-run --user --scope -q cargo test -- --nocapture"}"#,
                "test result: ok.",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"systemd-run --user --scope -q -E PATH cargo test"}"#,
                "test result: ok.",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "thread 'x' panicked at src/lib.rs:1\ntest result: ok. 1 passed; 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Ran,
            ),
            (
                "Bash",
                r#"{"command":"PATH=/usr/bin:$PATH cargo test"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"timeout 60 cargo test"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo build && cargo test"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test | tail"}"#,
                "test result: ok. 5 passed; 0 failed\nerror: 1 target failed:",
                false,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"cargo clippy | tail"}"#,
                "    Finished `dev` profile\nerror: used unwrap()",
                false,
                CheckKind::Build,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"pytest | tail"}"#,
                "1 passed 1447 failed 0",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo test"}"#,
                "kill: sending signal to 357359 failed: No such process",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"pytest | tail"}"#,
                "failed 2",
                false,
                CheckKind::Tests,
                CheckOutcome::Failed,
            ),
            (
                "Bash",
                r#"{"command":"(cargo test)"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"{ cargo test; }"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"do cargo test"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"then cargo test"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"time cargo test"}"#,
                "test result: ok. 0 failed",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"systemd-run --user --scope -q cargo test"}"#,
                "test result: ok.",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"timeout -k 5 60 cargo test"}"#,
                "test result: ok.",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo +toolchain test"}"#,
                "test result: ok.",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"cargo nextest run"}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"npm run test"}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"pnpm run test"}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"yarn run test"}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"pnpm run build"}"#,
                "",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Bash",
                r#"{"command":"yarn build"}"#,
                "",
                false,
                CheckKind::Build,
                CheckOutcome::Passed,
            ),
            (
                "Read",
                r#"{"command":"cargo test"}"#,
                "",
                false,
                CheckKind::Tests,
                CheckOutcome::Passed,
            ),
        ];
        for (tool, payload, text, err, kind, outcome) in cases {
            let got = classify_check(ProviderId::Claude, tool, payload, text, err);
            if tool == "Read" {
                assert!(got.is_none(), "non-shell tools are ignored");
            } else {
                let (k, o, _) = got.expect("classified");
                assert_eq!((k, o), (kind, outcome), "{payload} / {text}");
            }
        }
        for command in [
            r#"rg "cargo test""#,
            "echo make",
            r#"git commit -m "fix cargo build""#,
        ] {
            let payload = serde_json::json!({"command": command}).to_string();
            assert!(
                classify_check(
                    ProviderId::Claude,
                    "Bash",
                    &payload,
                    "test result: ok.",
                    false
                )
                .is_none(),
                "{command} is not a check"
            );
        }
    }

    #[test]
    fn masked_unknown_and_success_markers_rule_outcomes() {
        // Masked commands are Ran unless a marker says otherwise.
        assert_eq!(
            classify_check(
                ProviderId::Claude,
                "Bash",
                r#"{"command":"cargo test | grep ok"}"#,
                "test result: ok. 0 failed",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Passed,
            "explicit cargo success still counts"
        );
        assert_eq!(
            classify_check(
                ProviderId::Claude,
                "Bash",
                r#"{"command":"cargo test | grep ok"}"#,
                "some output",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Ran
        );
        assert_eq!(
            classify_check(
                ProviderId::Antigravity,
                "run_command",
                r#"{"CommandLine":"cargo test"}"#,
                "some output",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Ran,
            "no exit code in structured data is never a pass"
        );
        assert_eq!(
            classify_check(
                ProviderId::Grok,
                "Bash",
                r#"{"command":"cargo test"}"#,
                "some output",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Ran,
            "Grok waits for its own exit-code capture"
        );
        assert_eq!(
            classify_check(
                ProviderId::Claude,
                "Bash",
                r#"{"command":"cargo test"}"#,
                "some output",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Passed
        );
        assert_eq!(
            classify_check(
                ProviderId::Codex,
                "Bash",
                r#"{"command":"cd app && cargo test"}"#,
                "some output",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Passed,
            "&& is allowed"
        );
        assert_eq!(
            classify_check(
                ProviderId::Claude,
                "Bash",
                r#"{"command":"cargo test; true"}"#,
                "some output",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Ran
        );
        assert_eq!(
            classify_check(
                ProviderId::Claude,
                "Bash",
                r#"{"command":"cargo test &"}"#,
                "some output",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Ran
        );
        assert_eq!(
            classify_check(
                ProviderId::Claude,
                "Bash",
                r#"{"command":"vitest"}"#,
                "Test Files  1 passed (1)\nTests: 4 passed",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Passed
        );
        assert_eq!(
            classify_check(
                ProviderId::Antigravity,
                "Bash",
                r#"{"command":"jest"}"#,
                "FAIL src/a.test.ts\nTests: 1 failed, 2 total",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Failed,
            "heuristics stay for providers without a trusted exit"
        );
        assert_eq!(
            classify_check(
                ProviderId::OpenCode,
                "Bash",
                r#"{"command":"npm test"}"#,
                "Tests: 1 failed",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Ran,
            "an unknown wrapper runner ignores test markers"
        );
        assert_eq!(
            classify_check(
                ProviderId::OpenCode,
                "Bash",
                r#"{"command":"npm test"}"#,
                "anything",
                true
            )
            .unwrap()
            .1,
            CheckOutcome::Failed
        );
        assert_eq!(
            classify_check(
                ProviderId::OpenCode,
                "Bash",
                r#"{"command":"cargo test"}"#,
                "test result: ok. 5 passed; 0 failed",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Passed,
            "a zero failed count is not a failure"
        );
        assert_eq!(
            classify_check(
                ProviderId::OpenCode,
                "Bash",
                r#"{"command":"cargo test"}"#,
                "    Finished `test` profile\n5 passed; 0 failed",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Ran,
            "Finished only proves a build, not tests"
        );
        assert_eq!(
            classify_check(
                ProviderId::OpenCode,
                "Bash",
                r#"{"command":"cargo build"}"#,
                "    Finished `dev` profile",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Passed
        );
        assert_eq!(
            classify_check(
                ProviderId::OpenCode,
                "Bash",
                r#"{"command":"pytest"}"#,
                "5 passed, 0 failed",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Passed
        );
    }

    #[test]
    fn structured_exit_code_is_required_for_untrusted_provider_trust() {
        let status =
            |provider: ProviderId, command: &str, output: &str, structured: Option<&str>| {
                let mut turn = shell_turn(&[(command, output, false)], None);
                for m in &mut turn {
                    if m.role == Role::ToolResult {
                        m.tool_payload_json = structured.map(str::to_string);
                    }
                }
                extract(&turn, Path::new("/w"), provider, &HashSet::new()).checks[0].status
            };
        for provider in [
            ProviderId::Antigravity,
            ProviderId::OpenCode,
            ProviderId::Local,
            ProviderId::Grok,
            ProviderId::Copilot,
        ] {
            assert_eq!(
                status(
                    provider,
                    "cargo build",
                    "some output",
                    Some(r#"{"exit_code":0}"#)
                ),
                CheckStatus::Passed,
                "{provider:?}"
            );
            assert_eq!(
                status(
                    provider,
                    "cargo build",
                    "some output",
                    Some(r#"{"content":[]}"#)
                ),
                CheckStatus::Ran,
                "{provider:?}: missing exit code"
            );
            assert_eq!(
                status(provider, "cargo build", "some output", None),
                CheckStatus::Ran,
                "{provider:?}: no structured data"
            );
            assert_eq!(
                status(
                    provider,
                    "cargo build",
                    "some output",
                    Some(r#"{"exit_code":7}"#)
                ),
                CheckStatus::Failed,
                "{provider:?}: non-zero exit code"
            );
            assert_eq!(
                status(
                    provider,
                    "cargo build",
                    "    Finished `dev` profile",
                    Some(r#"{"content":[]}"#)
                ),
                CheckStatus::Passed,
                "{provider:?}: success marker still counts without exit code"
            );
        }
    }

    #[test]
    fn a_background_task_is_running_stopped_or_how_it_ended() {
        let status = |structured: Option<&str>, running: &[&str]| {
            let mut turn = shell_turn(&[("cargo build", "", false)], None);
            for m in &mut turn {
                if m.role == Role::ToolResult {
                    m.tool_payload_json = structured.map(str::to_string);
                }
            }
            let running = running.iter().map(|id| id.to_string()).collect();
            extract(&turn, Path::new("/w"), ProviderId::Claude, &running).checks[0].status
        };
        let task = Some(r#"{"backgroundTaskId":"task-1"}"#);
        assert_eq!(status(None, &[]), CheckStatus::Passed);
        let foreground = Some(r#"{"stdout":"","stderr":""}"#);
        assert_eq!(status(foreground, &[]), CheckStatus::Passed);
        assert_eq!(status(task, &["c0"]), CheckStatus::Running);
        assert_eq!(status(task, &[]), CheckStatus::Stopped, "session gone");
        for (end, expected) in [
            ("completed", CheckStatus::Passed),
            ("failed", CheckStatus::Failed),
            ("stopped", CheckStatus::Stopped),
        ] {
            let saved = format!(r#"{{"backgroundTaskId":"task-1","xadeBackgroundEnd":"{end}"}}"#);
            assert_eq!(status(Some(&saved), &["c0"]), expected, "{end}");
        }
        assert_eq!(
            status(Some(r#"{"backgroundTaskId":""}"#), &[]),
            CheckStatus::Passed,
            "empty id is not a background task"
        );
    }

    #[test]
    fn a_masked_background_command_that_completed_only_ran() {
        let status = |command: &str| {
            let mut turn = shell_turn(&[(command, "", false)], None);
            for m in &mut turn {
                if m.role == Role::ToolResult {
                    m.tool_payload_json =
                        Some(r#"{"backgroundTaskId":"b1","xadeBackgroundEnd":"completed"}"#.into());
                }
            }
            extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new()).checks[0].status
        };
        assert_eq!(status("cd app && cargo test"), CheckStatus::Passed);
        assert_eq!(status("cargo test | tail -5"), CheckStatus::Ran);
        assert_eq!(status("cargo test; echo done"), CheckStatus::Ran);
    }

    #[test]
    fn a_completed_background_check_passes_only_when_its_exit_code_is_its_own() {
        let status = |command: &str, structured: &str| {
            let mut turn = shell_turn(&[(command, "", false)], None);
            for m in &mut turn {
                if m.role == Role::ToolResult {
                    m.tool_payload_json = Some(structured.into());
                }
            }
            extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new()).checks[0].status
        };
        let done = r#"{"backgroundTaskId":"task-1","xadeBackgroundEnd":"completed"}"#;
        for command in [
            "cargo test 2>&1",
            "cargo test &> test.log",
            "gh pr checks 1 --watch",
        ] {
            assert_eq!(status(command, done), CheckStatus::Passed, "{command}");
        }
        for command in [
            "cargo test 2>&1|tail -5",
            "cargo test >test.log;echo done",
            "cargo test 2>&1\necho done",
        ] {
            assert_eq!(status(command, done), CheckStatus::Ran, "{command}");
        }
        // The exit code is the last step's: it speaks for a lone check run there.
        for command in [
            "sleep 10; cargo test",
            "sleep 10\ncargo test 2>&1",
            "cd app && sleep 1; cargo test;",
        ] {
            assert_eq!(status(command, done), CheckStatus::Passed, "{command}");
        }
        for command in [
            "cargo test | tail",
            "cargo test; echo done",
            "cargo build; cargo test",
            "false || cargo test",
            "cat log | wc; cargo test",
            "sleep 10; cargo test &",
        ] {
            assert_eq!(status(command, done), CheckStatus::Ran, "{command}");
        }
        // A report naming the check reads the same.
        for (command, expected) in [
            ("sleep 10; cargo test", CheckStatus::Passed),
            ("cargo test 2>&1", CheckStatus::Passed),
            ("cargo test; echo done", CheckStatus::PassedReported),
        ] {
            let mut turn = shell_turn(
                &[(command, "", false)],
                Some("pass | tests | All | cargo test"),
            );
            for m in &mut turn {
                if m.role == Role::ToolResult {
                    m.tool_payload_json = Some(done.into());
                }
            }
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
            assert_eq!(data.checks[0].status, expected, "{command}");
        }
        // In the foreground a redirected recognized command is trusted on exit 0.
        let foreground = r#"{"stdout":"","stderr":""}"#;
        assert_eq!(status("cargo build 2>&1", foreground), CheckStatus::Passed);
        assert_eq!(
            status("sleep 10; cargo build", foreground),
            CheckStatus::Ran
        );
        // `gh run watch` is a check only when its exit code follows the run.
        for structured in [foreground, done] {
            assert_eq!(
                status("gh run watch 1 --exit-status", structured),
                CheckStatus::Passed,
                "{structured}"
            );
            let mut turn = shell_turn(&[("gh run watch 1", "", false)], None);
            for m in &mut turn {
                if m.role == Role::ToolResult {
                    m.tool_payload_json = Some(structured.into());
                }
            }
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
            assert!(data.checks.is_empty(), "{structured}");
        }
    }

    #[test]
    fn a_background_command_has_a_row_only_as_a_check() {
        let rows = |command: &str, report: Option<&str>| {
            let mut turn = shell_turn(&[(command, "", false)], report);
            for m in &mut turn {
                if m.role == Role::ToolResult {
                    m.tool_payload_json = Some(r#"{"backgroundTaskId":"task-1"}"#.into());
                }
            }
            let running = HashSet::from(["c0".to_string()]);
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &running);
            let rows: Vec<_> = data
                .checks
                .iter()
                .map(|row| (row.name.clone(), row.status))
                .collect();
            (rows, data.background)
        };
        let running = |name: &str| (vec![(name.to_string(), CheckStatus::Running)], true);
        assert_eq!(rows("cargo test", None), running("cargo test"));
        assert_eq!(
            rows("gh run watch 1 --exit-status", None),
            running("gh run")
        );
        assert_eq!(rows("gh run watch 1", None), (vec![], false));
        assert_eq!(rows("npm run dev", None), (vec![], false));
        assert_eq!(
            rows("./ci.sh", Some("pass | CI | Pipeline | ./ci.sh")),
            running("CI")
        );
        assert_eq!(
            rows("cargo test", Some("skip | lint | Style | later")).0,
            [
                ("lint".to_string(), CheckStatus::NotRun),
                ("cargo test".to_string(), CheckStatus::Running),
            ],
            "the report's rows come first"
        );
    }

    #[test]
    fn checks_report_table_uses_xade_evidence_and_failed_rows_come_first() {
        let report = "PASS | card tests | A | cargo test -p a\n\
            pass | build | B | cargo test -p b\n\
            pass | lint | Lint | npm run lint\n\
            pass | ghost | Ghost | ./never-ran.sh\n\
            fail | broken | Broken | anything\n\
            skip | suite | Full suite | not run yet";
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: ok. 0 failed", false),
                ("cargo test -p b", "test result: FAILED. 1 failed", false),
                ("npm run lint", "all good", false),
            ],
            Some(report),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Grok, &HashSet::new());
        assert_eq!(data.checks.len(), 6);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
        assert_eq!(data.checks[1].status, CheckStatus::Failed);
        assert_eq!(row_named(&data, "card tests").status, CheckStatus::Passed);
        assert_eq!(
            row_named(&data, "build").status,
            CheckStatus::Failed,
            "Xade saw it fail, so a reported pass becomes Failed"
        );
        assert_eq!(
            row_named(&data, "lint").status,
            CheckStatus::PassedReported,
            "ran with unknown result: reported pass, marked model-reported"
        );
        assert_eq!(row_named(&data, "ghost").status, CheckStatus::NotConfirmed);
        assert_eq!(row_named(&data, "broken").status, CheckStatus::Failed);
        let skip = row_named(&data, "suite");
        assert_eq!(skip.status, CheckStatus::NotRun);
        assert_eq!(skip.detail, "not run yet");
        assert!(!skip.detail_is_command);
    }

    #[test]
    fn zoom_and_review_use_different_icons() {
        assert_ne!(icons::ZOOM, icons::CHANGES_REVIEW);
        assert_ne!(icons::ZOOM, icons::MAXIMIZE);
    }

    #[test]
    fn green_requires_a_whole_segment_exact_match() {
        let turn = shell_turn(
            &[
                ("cargo test --no-run", "test result: ok. 0 failed", false),
                ("echo cargo test", "cargo test", false),
            ],
            Some("pass | tests | Tests pass | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(
            data.checks[0].status,
            CheckStatus::NotConfirmed,
            "a partial command match shows Not confirmed"
        );

        let turn = shell_turn(
            &[(
                "cd app && PATH=/usr/local/bin:$PATH cargo test foo 2>&1 | tail -n 20",
                "test result: ok. 0 failed",
                false,
            )],
            Some("pass | tests | Foo tests | cargo test foo"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(
            data.checks[0].status,
            CheckStatus::Passed,
            "env prefixes, redirections and pipes still match a whole segment"
        );

        let turn = shell_turn(
            &[("cargo test -p xade", "test result: ok. 0 failed", false)],
            Some("pass | tests | Tests pass | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks[0].status, CheckStatus::NotConfirmed);

        // A marker-green segment is only that segment unless the whole chain is trusted `&&`.
        let two = "pass | linter | Style clean | cargo fmt --check\n\
                   pass | tests | Tests pass | cargo test";
        let ok = "test result: ok. 3 passed; 0 failed";

        let turn = shell_turn(&[("cargo fmt --check; cargo test", ok, false)], Some(two));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "linter").status,
            CheckStatus::PassedReported,
            "the semicolon chain only passed because cargo test printed its marker"
        );
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);

        let turn = shell_turn(
            &[("cargo fmt --check; cargo test 2>&1 | tail -3", ok, false)],
            Some(two),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "linter").status,
            CheckStatus::PassedReported
        );
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);

        let turn = shell_turn(&[("cargo fmt --check && cargo test", ok, false)], Some(two));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "linter").status,
            CheckStatus::Passed,
            "trusted all-&& success makes every segment green"
        );
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);

        let turn = shell_turn(
            &[("cargo test; cargo fmt --check", ok, false)],
            Some(
                "pass | tests | Tests pass | cargo test\n\
                 pass | linter | Style clean | cargo fmt --check",
            ),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
        assert_eq!(
            row_named(&data, "linter").status,
            CheckStatus::PassedReported
        );
    }

    #[test]
    fn reported_rows_are_capped_at_twenty_with_failures_first_and_cut_count() {
        let mut report = String::new();
        for i in 0..499 {
            report.push_str(&format!("pass | p{i} | Pass {i} | cmd {i}\n"));
        }
        report.push_str("fail | broken | Broken | cargo test");
        let turn = shell_turn(&[], Some(&report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 20);
        assert_eq!(data.checks_cut, 480);
        assert_eq!(data.checks[0].name, "broken");
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn checks_block_choice_ignores_quotes_and_takes_the_last_valid_block() {
        let quoted = vec![
            msg(Role::User, "go", None, None),
            msg(
                Role::Assistant,
                "> ```checks\n> pass | quoted | Quoted | cargo test\n> ```",
                None,
                None,
            ),
        ];
        let data = extract(
            &quoted,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert!(data.checks.is_empty());

        let multiple = vec![
            msg(Role::User, "go", None, None),
            msg(
                Role::Assistant,
                "> ```checks\n> pass | quoted | Quoted | cargo test\n> ```\n\n\
                 ```checks\npass | first | First | cargo check\n```\n\n\
                 ```checks\nfail | last | Last | cargo test\n```",
                None,
                None,
            ),
        ];
        let data = extract(
            &multiple,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].name, "last");
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn checks_report_is_out_of_date_after_an_edit_or_restore() {
        let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let app_started = at;
        let edit = |t: OffsetDateTime| {
            Some(LastEdit {
                files: Some(t),
                locks: None,
            })
        };
        let c = checks_row(CheckStatus::Passed, Some(at + Duration::seconds(10)));
        assert_eq!(c.shown_status(None, app_started), CheckStatus::Passed);
        assert_eq!(
            c.shown_status(edit(at + Duration::seconds(11)), app_started),
            CheckStatus::OutOfDate
        );
        assert_eq!(
            c.shown_status(edit(at + Duration::seconds(9)), app_started),
            CheckStatus::Passed,
            "an edit before the check does not"
        );
        assert_eq!(
            c.shown_status(None, at + Duration::seconds(11)),
            CheckStatus::OutOfDate,
            "a restored session never shows green"
        );
        assert_eq!(
            checks_row(CheckStatus::Failed, Some(at))
                .shown_status(edit(at + Duration::seconds(1)), app_started),
            CheckStatus::Failed
        );
        assert_eq!(
            checks_row(CheckStatus::NotRun, Some(at))
                .shown_status(edit(at + Duration::seconds(1)), app_started),
            CheckStatus::NotRun
        );
    }

    #[test]
    fn lockfiles_only_stale_a_pass_if_changed_after_it_ended() {
        let start = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let end = start + Duration::seconds(10);
        let app_started = OffsetDateTime::UNIX_EPOCH;
        let row = |ended_at| CheckRow {
            status: CheckStatus::Passed,
            name: "tests".into(),
            description: String::new(),
            detail: "cargo test".into(),
            detail_is_command: true,
            started_at: Some(start),
            ended_at,
            no_tests: false,
            was_failing: false,
            output_call: None,
        };
        let edit = |files: Option<OffsetDateTime>, locks: Option<OffsetDateTime>| {
            Some(LastEdit { files, locks })
        };
        let mid = || Some(start + Duration::seconds(5));
        assert_eq!(
            row(Some(end)).shown_status(edit(None, mid()), app_started),
            CheckStatus::Passed,
            "a lockfile changed between start and end"
        );
        assert_eq!(
            row(Some(end)).shown_status(edit(None, Some(end + Duration::seconds(1))), app_started),
            CheckStatus::OutOfDate,
            "a lockfile changed after the end"
        );
        assert_eq!(
            row(Some(end)).shown_status(edit(mid(), None), app_started),
            CheckStatus::OutOfDate,
            "a source file changed between start and end"
        );
        assert_eq!(
            row(Some(end)).shown_status(edit(mid(), mid()), app_started),
            CheckStatus::OutOfDate,
            "a source file and a lockfile changed between start and end"
        );
        assert_eq!(
            row(None).shown_status(edit(None, Some(start + Duration::seconds(1))), app_started),
            CheckStatus::OutOfDate,
            "a background check's lockfile changed after start"
        );
        assert_eq!(
            row(Some(end)).shown_status(edit(mid(), None), app_started),
            CheckStatus::OutOfDate,
            "a lockfile saved in the editor during the run is a file edit"
        );

        let dir = std::env::temp_dir().join(format!("xade-lock-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("Cargo.lock");
        std::fs::write(&lock, "lock\n").unwrap();
        std::fs::remove_file(&lock).unwrap();
        let deleted = newest_edit_time(&[(lock, true)], start + Duration::seconds(5));
        assert_eq!(deleted.locks, None, "a deleted lockfile is a file edit");
        assert_eq!(
            row(Some(end)).shown_status(Some(deleted), app_started),
            CheckStatus::OutOfDate,
            "a lockfile deleted during the run"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checks_report_adds_an_observed_failure_the_model_omitted() {
        let turn = shell_turn(
            &[
                ("npm run build", "error: build failed", true),
                ("cargo test -p a", "test result: ok. 0 failed", false),
            ],
            Some("pass | card tests | Result card tests | cargo test -p a"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 2);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
        assert_eq!(data.checks[0].name, "npm run build");
        assert_eq!(data.checks[1].name, "card tests");
        assert_eq!(data.checks[1].status, CheckStatus::Passed);

        // A later successful run of the same command is the latest run and clears it.
        let turn = shell_turn(
            &[
                ("npm run build", "error: build failed", true),
                ("npm run build", "ok", false),
            ],
            Some("pass | build | Build | npm run build"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
    }

    #[test]
    fn no_report_shows_observed_checks_by_command_or_none() {
        let turn = shell_turn(
            &[(
                "cargo test --manifest-path foo/Cargo.toml",
                "test result: ok. 0 failed",
                false,
            )],
            None,
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].name, "cargo test");
        assert_eq!(
            data.checks[0].detail,
            "cargo test --manifest-path foo/Cargo.toml"
        );
        assert_ne!(data.checks[0].name, "Tests");
        assert_eq!(data.checks[0].status, CheckStatus::Passed);

        let ordinary = shell_turn(
            &[
                ("ls", "src", false),
                ("git status", "clean", false),
                ("rg missing src", "", true),
            ],
            None,
        );
        let data = extract(
            &ordinary,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert!(data.checks.is_empty(), "ordinary commands are not checks");
        assert!(
            !data.saw_failure,
            "an ordinary failing command is not a check"
        );

        let empty = shell_turn(&[], None);
        let data = extract(&empty, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.checks.is_empty());
    }

    #[test]
    fn reported_command_matches_inside_a_compound_pipeline_by_tokens() {
        let turn = shell_turn(
            &[(
                "cd app && PATH=/usr/bin:$PATH cargo test foo 2>&1 | tail -n 40",
                "test result: ok. 3 passed; 0 failed",
                false,
            )],
            Some("pass | tests | Foo tests | cargo test foo"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        assert_eq!(data.checks[0].name, "tests");
    }

    #[test]
    fn failed_compound_command_makes_reported_passes_unconfirmed_and_adds_a_failure() {
        let turn = shell_turn(
            &[(
                "cargo fmt --check && cargo test",
                "error: could not compile",
                true,
            )],
            Some(
                "pass | linter | Style clean | cargo fmt --check\n\
                 pass | tests | Tests pass | cargo test",
            ),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(
            row_named(&data, "linter").status,
            CheckStatus::NotConfirmed,
            "we cannot tell which part of the compound command failed"
        );
        assert_eq!(row_named(&data, "tests").status, CheckStatus::NotConfirmed);
        let observed = data
            .checks
            .iter()
            .find(|row| row.name == "cargo test")
            .expect("the omitted compound failure gets its own red row");
        assert_eq!(observed.status, CheckStatus::Failed);
        assert_eq!(observed.detail, "cargo fmt --check && cargo test");

        // A reported failure covering the compound command avoids the extra row.
        let turn = shell_turn(
            &[(
                "cargo fmt --check && cargo test",
                "error: could not compile",
                true,
            )],
            Some("fail | linter | Style fails | cargo fmt --check"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn a_printed_exit_code_settles_a_masked_check() {
        use CheckStatus::{Failed, Passed, PassedReported};
        let status = |command: &str, output: &str| {
            let turn = shell_turn(
                &[(command, output, false)],
                Some("pass | project | All good | ./check.sh"),
            );
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
            assert_eq!(data.checks.len(), 1, "{command}: {:?}", data.checks);
            data.checks[0].status
        };
        let echo = "sed -i s/a/b/ x.css\n./check.sh; echo \"exit $?\"; git diff";
        for (command, output, want) in [
            (echo, "2 ok\nexit 0\n+b", Passed),
            (echo, "exit 1\n+b", Failed),
            ("./check.sh 2>&1\necho $?", "fine\n0", Passed),
            ("./check.sh; echo \"[$?]\"", "[127]", Failed),
            // Nothing says which run, or whose code, it is.
            (echo, "exit 0\nexit 0", PassedReported),
            (echo, "2 ok", PassedReported),
            (
                "./check.sh | tail -3; echo \"exit $?\"",
                "exit 0",
                PassedReported,
            ),
            ("./check.sh; ls; echo \"exit $?\"", "exit 0", PassedReported),
            ("./check.sh; echo \"exit $? $X\"", "exit 0", PassedReported),
            (
                "./check.sh; echo \"exit $?\" > log",
                "exit 0",
                PassedReported,
            ),
        ] {
            assert_eq!(status(command, output), want, "{command} -> {output}");
        }
        assert_ne!(status(echo, "1 test FAILED\nexit 0"), Passed);

        // A known runner that failed is one red row, not a second one beside the report's.
        let turn = shell_turn(
            &[("npm test; echo \"exit $?\"", "exit 1", false)],
            Some("pass | tests | All good | npm test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, Failed);
    }

    #[test]
    fn one_scanner_handles_quotes_redirections_and_shell_wrappers() {
        let status = |command: &str, output: &str, reported: &str| {
            let report = format!("pass | check | Check | {reported}");
            let turn = shell_turn(&[(command, output, false)], Some(&report));
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
            assert_eq!(data.checks.len(), 1, "{command}: {:?}", data.checks);
            data.checks[0].status
        };
        for (command, output, reported, expected) in [
            (
                "./check.sh 2>&1",
                "",
                "./check.sh 2>&1",
                CheckStatus::Passed,
            ),
            (
                "./check.sh &> log",
                "",
                "./check.sh &> log",
                CheckStatus::Passed,
            ),
            (
                r#"./check.sh --skip "a\|b;c""#,
                "",
                r#"./check.sh --skip "a\|b;c""#,
                CheckStatus::Passed,
            ),
            (
                "./check.sh | tail -3",
                "",
                "./check.sh | tail -3",
                CheckStatus::PassedReported,
            ),
            (
                "./check.sh &",
                "",
                "./check.sh &",
                CheckStatus::PassedReported,
            ),
            (
                "! ./check.sh",
                "",
                "! ./check.sh",
                CheckStatus::PassedReported,
            ),
            (
                r#"eval "./check.sh; true""#,
                "",
                r#"eval "./check.sh; true""#,
                CheckStatus::PassedReported,
            ),
            (
                "bash -lc './check.sh'",
                "",
                "bash -lc './check.sh'",
                CheckStatus::Passed,
            ),
            (
                "bash -lc './check.sh'",
                "",
                "./check.sh",
                CheckStatus::Passed,
            ),
            (
                r#"bash -c "cargo test | tail -3""#,
                "",
                r#"bash -c "cargo test | tail -3""#,
                CheckStatus::PassedReported,
            ),
            (
                r#"bash -c "./check.sh; echo $?""#,
                "0",
                r#"bash -c "./check.sh; echo $?""#,
                CheckStatus::PassedReported,
            ),
            (
                "./check.sh # it's fine\ntrue",
                "",
                "./check.sh # it's fine",
                CheckStatus::PassedReported,
            ),
            (
                "./check.sh # all good",
                "",
                "./check.sh",
                CheckStatus::Passed,
            ),
            (
                "bash -o pipefail -c './check.sh; true'",
                "",
                "bash -o pipefail -c './check.sh; true'",
                CheckStatus::PassedReported,
            ),
            (
                "bash -euo pipefail -c './check.sh | tee log; echo done'",
                "",
                "bash -euo pipefail -c './check.sh | tee log; echo done'",
                CheckStatus::PassedReported,
            ),
            (
                "sudo bash -c './check.sh; true'",
                "",
                "sudo bash -c './check.sh; true'",
                CheckStatus::PassedReported,
            ),
            (
                "docker run img sh -c './check.sh; true'",
                "",
                "docker run img sh -c './check.sh; true'",
                CheckStatus::PassedReported,
            ),
            (
                "ssh host './check.sh; true'",
                "",
                "ssh host './check.sh; true'",
                CheckStatus::PassedReported,
            ),
            (
                "time ! ./check.sh",
                "",
                "time ! ./check.sh",
                CheckStatus::PassedReported,
            ),
        ] {
            assert_eq!(
                status(command, output, reported),
                expected,
                "{command} / {reported}"
            );
        }
    }

    #[test]
    fn exit_zero_beats_output_text_for_unmasked_recognized_checks() {
        let data = extract(
            &shell_turn(&[("cargo test", "error: expected", false)], None),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].status, CheckStatus::Passed);

        let data = extract(
            &shell_turn(
                &[("cargo test | tail", "test result: FAILED. 1 failed", false)],
                None,
            ),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].status, CheckStatus::Failed);

        let report = "pass | check | Check | ./check.sh";
        let data = extract(
            &shell_turn(&[("./check.sh", "1 test FAILED", false)], Some(report)),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);

        let data = extract(
            &shell_turn(&[("./check.sh", "1 test FAILED", false)], None),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert!(data.checks.is_empty(), "no report shows no red row");

        let data = extract(
            &shell_turn(&[("cargo test", "error: boom", false)], None),
            Path::new("/w"),
            ProviderId::Antigravity,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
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
            checks::row_tooltip(&data.checks[0], data.checks[0].status),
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
            !checks::row_tooltip(&data.checks[0], data.checks[0].status).contains("0 tests ran")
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

    #[test]
    fn go_test_with_no_tests_is_grey_but_a_real_ok_line_is_not() {
        let report = "pass | tests | Tests | go test ./...";
        for output in [
            "ok  \texample.com/pkg\t0.001s [no tests to run]\n",
            "?   \texample.com/pkg\t[no test files]\n",
        ] {
            let data = extract(
                &shell_turn(&[("go test ./...", output, false)], Some(report)),
                Path::new("/w"),
                ProviderId::Claude,
                &HashSet::new(),
            );
            assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
            assert!(data.checks[0].no_tests, "{output}");
        }

        let output = "?   \texample.com/empty\t[no test files]\nok  \texample.com/pkg\t0.1s\n";
        let data = extract(
            &shell_turn(&[("go test ./...", output, false)], Some(report)),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        assert!(!data.checks[0].no_tests);
    }

    #[test]
    fn a_leading_comment_does_not_hide_a_failing_check() {
        let turn = shell_turn(
            &[(
                "# run the tests\ncargo test",
                "test result: FAILED. 1 failed",
                true,
            )],
            Some("pass | tests | Tests | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn recognizes_more_check_forms_and_keeps_mutating_forms_unrecognized() {
        let kind = |command: &str| {
            let payload = serde_json::json!({"command": command}).to_string();
            classify_check(ProviderId::Claude, "Bash", &payload, "", false).map(|(kind, ..)| kind)
        };
        for (command, expected) in [
            ("cargo fmt --check", CheckKind::Build),
            ("npm run test", CheckKind::Tests),
            ("npm run e2e", CheckKind::Tests),
            ("npm run build", CheckKind::Build),
            ("npm run lint", CheckKind::Build),
            ("npm run typecheck", CheckKind::Build),
            ("npm run check", CheckKind::Build),
            ("npm run format:check", CheckKind::Build),
            ("pnpm test", CheckKind::Tests),
            ("pnpm e2e", CheckKind::Tests),
            ("pnpm lint", CheckKind::Build),
            ("yarn test", CheckKind::Tests),
            ("yarn format:check", CheckKind::Build),
            ("bun test", CheckKind::Tests),
            ("bun run build", CheckKind::Build),
            ("deno test", CheckKind::Tests),
            ("deno check", CheckKind::Build),
            ("deno lint", CheckKind::Build),
            ("deno fmt --check", CheckKind::Build),
            ("eslint .", CheckKind::Build),
            ("biome check .", CheckKind::Build),
            ("biome lint .", CheckKind::Build),
            ("biome ci .", CheckKind::Build),
            ("prettier --check .", CheckKind::Build),
            ("prettier -c .", CheckKind::Build),
            ("ruff check .", CheckKind::Build),
            ("ruff format --check .", CheckKind::Build),
            ("ruff format --diff .", CheckKind::Build),
            ("mypy .", CheckKind::Build),
            ("pyright .", CheckKind::Build),
            ("golangci-lint run", CheckKind::Build),
            ("rubocop", CheckKind::Build),
            ("dotnet test", CheckKind::Tests),
            ("dotnet build", CheckKind::Build),
            ("bazel test //...", CheckKind::Tests),
            ("bazel build //...", CheckKind::Build),
            ("swift test", CheckKind::Tests),
            ("swift build", CheckKind::Build),
            ("mix test", CheckKind::Tests),
            ("zig test src/main.zig", CheckKind::Tests),
            ("zig build", CheckKind::Build),
            ("zig build test", CheckKind::Tests),
            ("mvn test", CheckKind::Tests),
            ("mvn verify", CheckKind::Tests),
            ("mvn package", CheckKind::Build),
            ("mvnw compile", CheckKind::Build),
            ("gradle test", CheckKind::Tests),
            ("gradle check", CheckKind::Tests),
            ("gradle build", CheckKind::Build),
            ("gradlew build", CheckKind::Build),
            ("just test", CheckKind::Tests),
            ("just e2e", CheckKind::Tests),
            ("just lint", CheckKind::Build),
            ("just check", CheckKind::Build),
            ("just build", CheckKind::Build),
            ("just typecheck", CheckKind::Build),
            ("just fmt-check", CheckKind::Build),
            ("python -m mypy .", CheckKind::Build),
            ("python3 -m ruff check .", CheckKind::Build),
        ] {
            assert_eq!(kind(command), Some(expected), "{command}");
        }
        for command in [
            "cargo fmt",
            "cargo fmt # --check",
            "cargo test --version",
            "mypy --version",
            "eslint --help",
            "pytest --version",
            "ruff check --exit-zero .",
            "prettier --check --write .",
            "prettier -c -w .",
            "eslint --fix .",
            "biome check --write .",
            "biome check --fix .",
            "biome lint --apply .",
            "biome ci --apply-unsafe .",
            "prettier --write .",
            "prettier .",
            "ruff check --fix .",
            "ruff format .",
            "golangci-lint run --fix .",
            "rubocop -a .",
            "rubocop -A .",
            "rubocop --autocorrect .",
            "rubocop --autocorrect-all .",
            "bun build",
            "just deploy",
            "git diff",
            "git status",
        ] {
            assert_eq!(kind(command), None, "{command}");
        }
    }

    #[test]
    fn launchers_reach_the_real_command_and_short_names_stay_sensible() {
        let kind = |command: &str| {
            let payload = serde_json::json!({"command": command}).to_string();
            classify_check(ProviderId::Claude, "Bash", &payload, "some output", false)
                .map(|(kind, ..)| kind)
        };
        for (command, expected) in [
            ("bunx eslint .", CheckKind::Build),
            ("pnpx vitest run", CheckKind::Tests),
            ("pnpm exec eslint .", CheckKind::Build),
            ("pnpm dlx playwright test", CheckKind::Tests),
            ("yarn dlx eslint .", CheckKind::Build),
            ("uv run pytest", CheckKind::Tests),
            ("uv run --with pytest mypy .", CheckKind::Build),
            ("uv run --python 3.12 -p . mypy .", CheckKind::Build),
            ("poetry run pytest", CheckKind::Tests),
            ("bundle exec rubocop", CheckKind::Build),
            ("nix develop -c cargo test", CheckKind::Tests),
            (
                "nix develop .#shell --command cargo build",
                CheckKind::Build,
            ),
        ] {
            assert_eq!(kind(command), Some(expected), "{command}");
        }
        assert_eq!(checks::short_command("pnpm exec eslint --fix ."), "eslint");
        assert_eq!(
            checks::short_command("nix develop -c cargo test"),
            "cargo test"
        );
        assert_eq!(checks::short_command("uv run pytest"), "pytest");
    }

    #[test]
    fn git_diff_check_and_python_scripts_match_reported_checks() {
        for command in [r#"git diff --check"#, r#"python3 -c "assert 1""#] {
            let report = format!("pass | check | Check | {command}");
            let turn = shell_turn(&[(command, "", false)], Some(&report));
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
            assert_eq!(data.checks.len(), 1, "{command}: {:?}", data.checks);
            assert_eq!(data.checks[0].status, CheckStatus::Passed, "{command}");
        }
        let turn = shell_turn(
            &[(
                "git add . && cargo test",
                "test result: FAILED. 1 failed",
                true,
            )],
            Some("pass | tests | Tests | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
        let turn = shell_turn(&[("python3 -c \"print('cargo test')\"", "", false)], None);
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.checks.is_empty());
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
    fn subagent_shell_runs_count_as_observed_checks() {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let report = "pass | tests | Tests | cargo test";
        let ok = subagent_run(
            "cargo test",
            base,
            true,
            "test result: ok. 5 passed; 0 failed",
        );
        let data = extract(
            &delegated_turn(std::slice::from_ref(&ok), report),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        assert_eq!(data.checks[0].started_at, Some(base));
        assert_eq!(data.checks[0].ended_at, None);

        let failed = subagent_run("cargo test", base, false, "test result: FAILED");
        let data = extract(
            &delegated_turn(&[failed], report),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn cut_subagent_output_cannot_confirm_a_masked_pass() {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let report = "pass | tests | Tests | cargo test";
        let mut masked = subagent_run(
            "cargo test 2>&1 | tail -20",
            base,
            true,
            "test result: ok. 5 passed; 0 failed",
        );
        let data = extract(
            &delegated_turn(std::slice::from_ref(&masked), report),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);

        masked.cut = true;
        let data = extract(
            &delegated_turn(&[masked], report),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);

        let mut unmasked = subagent_run(
            "cargo test",
            base,
            true,
            "test result: ok. 5 passed; 0 failed",
        );
        unmasked.cut = true;
        let data = extract(
            &delegated_turn(&[unmasked], report),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);

        let mut failed = subagent_run(
            "cargo test 2>&1 | tail -20",
            base,
            true,
            "test result: FAILED. 1 failed",
        );
        failed.cut = true;
        let data = extract(
            &delegated_turn(&[failed], report),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn a_later_subagent_pass_hides_the_leads_fixed_failure() {
        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let mut turn = vec![msg(Role::User, "go", None, None)];
        let mut lead_call = msg(
            Role::ToolCall,
            "",
            Some(("Bash", "lead-1")),
            Some(r#"{"command":"cargo test"}"#),
        );
        lead_call.created_at = base;
        let mut lead_result = msg(
            Role::ToolResult,
            "test result: FAILED. 1 failed",
            Some(("Bash", "lead-1")),
            None,
        );
        lead_result.is_error = true;
        lead_result.created_at = base + Duration::seconds(1);
        turn.extend([lead_call, lead_result]);
        let late = subagent_run(
            "cargo test",
            base + Duration::seconds(10),
            true,
            "test result: ok. 5 passed; 0 failed",
        );
        let mut payload = None;
        xade_core::set_subagent_shell(&mut payload, &[late]);
        let mut task_call = msg(Role::ToolCall, "", Some(("Task", "task-1")), Some("{}"));
        task_call.created_at = base + Duration::seconds(20);
        let mut task_result = msg(
            Role::ToolResult,
            "done",
            Some(("Task", "task-1")),
            payload.as_deref(),
        );
        task_result.created_at = base + Duration::seconds(21);
        let mut reply = msg(
            Role::Assistant,
            "done\n\n```checks\npass | tests | Tests | cargo test\n```",
            None,
            None,
        );
        reply.created_at = base + Duration::seconds(22);
        turn.extend([task_call, task_result, reply]);
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        assert!(!data.saw_failure);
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
    fn a_report_naming_a_whole_command_is_matched_step_by_step() {
        use CheckStatus::{Failed, NotConfirmed, Passed, PassedReported};
        let ok = "test result: ok. 3 passed; 0 failed";
        let masked = "./check.sh; echo \"exit $?\"";
        for (ran, output, is_error, reported, want) in [
            (masked, "2 ok\nexit 0", false, masked, Passed),
            (masked, "exit 1", false, masked, Failed),
            (masked, "2 ok", false, masked, PassedReported),
            (
                "cd app && ./check.sh",
                "",
                false,
                "cd app && ./check.sh",
                Passed,
            ),
            (
                "cargo test 2>&1 | tail -3",
                ok,
                false,
                "cargo test 2>&1 | tail -3",
                Passed,
            ),
            (
                "cargo test | tail -3",
                "",
                false,
                "cargo test | tail -3",
                PassedReported,
            ),
            // One proven step never makes the other one green.
            (
                "./lint.sh; cargo test",
                ok,
                false,
                "./lint.sh; cargo test",
                PassedReported,
            ),
            (
                "./lint.sh || true",
                "",
                false,
                "./lint.sh || true",
                PassedReported,
            ),
            ("./a.sh && ./b.sh", "boom", true, "./a.sh && ./b.sh", Failed),
            // Not the same steps.
            (
                "./a.sh; ./b.sh; ./c.sh",
                "",
                false,
                "./a.sh; ./c.sh",
                NotConfirmed,
            ),
            ("./a.sh", "", false, "./a.sh && ./b.sh", NotConfirmed),
            ("echo ./a.sh", "./a.sh", false, "./a.sh", NotConfirmed),
        ] {
            let report = format!("pass | project | All good | {reported}");
            let turn = shell_turn(&[(ran, output, is_error)], Some(&report));
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
            assert_eq!(data.checks[0].status, want, "{ran} / {reported}");
            assert_eq!(data.checks.len(), 1, "{ran}: {:?}", data.checks);
        }
    }

    #[test]
    fn a_fixed_failure_gets_no_row_but_an_unfixed_one_stays_red() {
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", true),
                ("cargo test", "test result: ok. 10 passed; 0 failed", false),
            ],
            Some("pass | tests | All tests pass | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
        assert_eq!(
            data.checks.len(),
            1,
            "the fixed failure gets no row: {:?}",
            data.checks
        );
        assert!(!data.saw_failure, "a fixed failure is not still failed");

        let turn = shell_turn(
            &[("cargo test -p a", "test result: FAILED. 1 failed", true)],
            Some("pass | linter | Style clean | cargo fmt --check"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        let failed = data
            .checks
            .iter()
            .find(|row| row.detail == "cargo test -p a")
            .expect("the omitted failure is listed");
        assert_eq!(
            failed.status,
            CheckStatus::Failed,
            "with no later pass it stays red"
        );
        assert!(data.saw_failure);

        // Same check tokens ignore wrappers, `--no-run` and `-j N`, but different filters differ.
        let turn = shell_turn(
            &[
                (
                    "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p a -j 2 --no-run",
                    "error: failed",
                    true,
                ),
                (
                    "timeout 60 cargo test -p b",
                    "test result: ok. 1 passed; 0 failed",
                    false,
                ),
            ],
            None,
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(
            data.checks
                .iter()
                .any(|row| row.detail.contains("-p a") && row.status == CheckStatus::Failed),
            "a passing -p b must not hide a failed -p a: {:?}",
            data.checks
        );
        assert!(data
            .checks
            .iter()
            .any(|row| row.detail.contains("-p b") && row.status == CheckStatus::Passed));
        assert!(data.saw_failure);
    }

    #[test]
    fn no_report_skips_a_fixed_failure_and_clears_saw_failure() {
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", true),
                ("cargo test", "test result: ok. 10 passed; 0 failed", false),
            ],
            Some("view"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].detail, "cargo test");
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        assert!(data.view);
        assert!(!data.saw_failure);

        let turn = shell_turn(
            &[("cargo test -p a", "test result: FAILED. 1 failed", true)],
            Some("view"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.saw_failure);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn a_later_ran_run_with_a_reported_pass_fixes_a_failure() {
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", true),
                ("cargo test -p a 2>&1 | tail -3", "", false),
            ],
            Some("pass | tests | Tests pass | cargo test -p a"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
        assert!(!data.saw_failure);
    }

    #[test]
    fn a_masked_zero_test_run_does_not_leave_a_fixed_failure_red() {
        let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", true),
                ("cargo test -p a 2>&1 | tail -3", zero, false),
            ],
            Some("pass | tests | Tests pass | cargo test -p a"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
        assert!(!data.checks[0].no_tests);
        assert!(!data.saw_failure);
        assert!(data
            .checks
            .iter()
            .all(|row| row.status != CheckStatus::Failed));
    }

    #[test]
    fn a_reported_pass_that_xade_saw_fail_stays_red() {
        let turn = shell_turn(
            &[("cargo test -p a", "test result: FAILED. 1 failed", true)],
            Some("pass | tests | Tests pass | cargo test -p a"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
        assert!(data.saw_failure);
    }

    #[test]
    fn the_users_card_checks_keep_only_the_six_real_results() {
        let failed = [
            (
                "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p xade",
                "error: test failed",
            ),
            (
                "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p xade -j 2",
                "error: test failed",
            ),
            (
                "timeout 60 systemd-run --user --scope -- cargo test -p xade --no-run",
                "error: could not compile",
            ),
            (
                "env FOO=bar systemd-run --user --scope -q -- cargo test -p xade",
                "error: test failed",
            ),
        ];
        let mut calls: Vec<(&str, &str, bool)> = failed
            .iter()
            .map(|(command, output)| (*command, *output, true))
            .collect();
        calls.push((
            "PATH=/usr/bin:$PATH systemd-run --user --scope -q -- cargo test -p xade",
            "test result: ok. 8 passed; 0 failed",
            false,
        ));
        calls.push(("python3 - <<'PY'\nprint('cargo test')\nPY", "ok", false));
        calls.push((
            r#"grep -n "cargo test" src/checks.rs"#,
            "src/checks.rs:1",
            false,
        ));
        let report = "pass | tests | All tests | cargo test -p xade\n\
            pass | linter | Style clean | ./lint.sh\n\
            pass | types | Types | ./types.sh\n\
            pass | docs | Docs | ./docs.sh\n\
            pass | unit | Unit | ./unit.sh\n\
            pass | e2e | Browser | ./e2e.sh";
        let turn = shell_turn(&calls, Some(report));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 6, "{:?}", data.checks);
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
        assert!(
            data.checks.iter().all(|row| row.name != "systemd-run"
                && row.name != "python3"
                && row.name != "grep"),
            "{:?}",
            data.checks
        );
    }

    #[test]
    fn off_marker_sets_checks_off_without_rows() {
        let turn = vec![
            msg(Role::User, "do it", None, None),
            msg(Role::Assistant, "done\n\n```checks\noff\n```", None, None),
        ];
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.checks_off);
        assert!(data.checks.is_empty());
        assert!(!data.view);
        // Observed failures still come through red even with checks off.
        let turn = shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", true)],
            Some("off"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.checks_off);
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn malformed_checks_block_is_treated_as_missing() {
        let turn = shell_turn(
            &[("cargo test", "test result: ok. 0 failed", false)],
            Some("not a check line\npass | | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].name, "cargo test");
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
    }

    #[test]
    fn newest_edit_time_uses_mtime_and_parent_for_deleted_files() {
        let dir = std::env::temp_dir().join(format!("xade-result-card-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "x\n").unwrap();
        let mtime = OffsetDateTime::from(std::fs::metadata(&path).unwrap().modified().unwrap());
        let arrival = mtime + Duration::seconds(30);
        assert_eq!(
            newest_edit_time(&[(path.clone(), false)], arrival).files,
            Some(mtime),
            "a surviving file's edit time is its mtime, not the comparison arrival"
        );
        // With another session having edited after a passing check, the check is stale.
        let c = checks_row(CheckStatus::Passed, Some(mtime - Duration::seconds(1)));
        assert_eq!(
            c.shown_status(
                Some(newest_edit_time(&[(path.clone(), false)], arrival)),
                OffsetDateTime::UNIX_EPOCH
            ),
            CheckStatus::OutOfDate,
            "a teammate edit after the check makes it stale"
        );
        let checked_after = checks_row(CheckStatus::Passed, Some(mtime + Duration::seconds(1)));
        assert_eq!(
            checked_after.shown_status(
                Some(newest_edit_time(&[(path.clone(), false)], arrival)),
                OffsetDateTime::UNIX_EPOCH
            ),
            CheckStatus::Passed,
            "an edit before the check leaves it fresh"
        );
        // Deleting the file for real leaves the parent directory's mtime as its edit time.
        std::fs::remove_file(&path).unwrap();
        let parent_mtime =
            OffsetDateTime::from(std::fs::metadata(&dir).unwrap().modified().unwrap());
        let deleted_arrival = parent_mtime + Duration::seconds(30);
        assert_eq!(
            newest_edit_time(&[(path.clone(), true)], deleted_arrival).files,
            Some(parent_mtime),
            "a deleted file uses its parent directory's mtime, not the comparison arrival"
        );
        assert_eq!(
            newest_edit_time(&[(path, false)], deleted_arrival).files,
            Some(parent_mtime),
            "a file removed before it could be stat'd falls back to its parent's mtime"
        );

        // Removing a directory tree uses the nearest surviving ancestor's mtime.
        let gone = dir.join("gone");
        let nested = gone.join("nested").join("b.rs");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, "y\n").unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        let dir_mtime = OffsetDateTime::from(std::fs::metadata(&dir).unwrap().modified().unwrap());
        let gone_arrival = dir_mtime + Duration::seconds(30);
        assert_eq!(
            newest_edit_time(&[(nested, true)], gone_arrival).files,
            Some(dir_mtime),
            "a removed directory's file walks up to the nearest existing ancestor"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newest_edit_time_keeps_existing_lockfiles_apart() {
        let dir = std::env::temp_dir().join(format!("xade-locks-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("Cargo.lock");
        let source = dir.join("src").join("a.rs");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&lock, "lock\n").unwrap();
        std::fs::write(&source, "fn a() {}\n").unwrap();
        let lock_mtime =
            OffsetDateTime::from(std::fs::metadata(&lock).unwrap().modified().unwrap());
        let source_mtime =
            OffsetDateTime::from(std::fs::metadata(&source).unwrap().modified().unwrap());
        let arrival = lock_mtime + Duration::seconds(30);
        let times = newest_edit_time(&[(lock.clone(), false), (source.clone(), false)], arrival);
        assert_eq!(times.locks, Some(lock_mtime));
        assert_eq!(times.files, Some(source_mtime));

        let empty_arrival = OffsetDateTime::UNIX_EPOCH + Duration::seconds(50);
        assert_eq!(
            newest_edit_time(&[], empty_arrival),
            LastEdit {
                files: Some(empty_arrival),
                locks: None,
            }
        );
        assert!(is_lockfile(&dir.join("package-lock.json")));
        assert!(is_lockfile(&dir.join("go.sum")));
        assert!(!is_lockfile(&dir.join("Cargo.lock.bak")));
        assert!(!is_lockfile(&source));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn view_marker_is_ignored_when_mixed_with_check_lines() {
        let view = vec![
            msg(Role::User, "show me", None, None),
            msg(Role::Assistant, "here\n\n```checks\nview\n```", None, None),
        ];
        let data = extract(&view, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(data.view);
        assert!(data.checks.is_empty());
        assert!(!data.saw_failure);

        let failed = shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", true)],
            Some("view"),
        );
        let data = extract(
            &failed,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert!(data.view);
        assert!(data.saw_failure);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);

        let failing_rg = shell_turn(&[("rg missing src", "", true)], Some("view"));
        let data = extract(
            &failing_rg,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert!(data.view);
        assert!(!data.saw_failure, "an ordinary command is not a check");
        assert!(data.checks.is_empty());

        let mixed = vec![
            msg(Role::User, "fix", None, None),
            msg(
                Role::Assistant,
                "done\n\n```checks\nview\npass | linter | Style clean | cargo fmt --check\n```",
                None,
                None,
            ),
        ];
        let data = extract(&mixed, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert!(!data.view, "mixed block uses its check lines");
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].name, "linter");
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
    fn heredocs_quotes_and_tool_arguments_are_never_checks() {
        let none_for = |command: &str| {
            let payload = serde_json::json!({ "command": command }).to_string();
            classify_check(
                ProviderId::Claude,
                "Bash",
                &payload,
                "test result: ok. 0 failed",
                false,
            )
        };
        for command in [
            "python3 - <<'PY'\ncargo test\nprint('cargo build')\nPY",
            "cat <<EOF\ncargo test\nEOF",
            "bash <<-EOF\n\tcargo test -p xade\n\tEOF",
            "echo \"a; cargo test\"",
            "echo \"cargo test\"",
            "grep -n \"cargo test\" src/lib.rs",
            "rg \"cargo test\"",
            "sed -i 's/cargo test/x/' a.rs",
            "git commit -m \"cargo test\"",
            "python3 -c \"print('cargo test')\"",
            "\"cargo test\"",
        ] {
            assert!(none_for(command).is_none(), "{command} is not a check");
        }
        let kotlin = r#"{"command":"python3 -m pytest -q"}"#;
        assert_eq!(
            classify_check(ProviderId::Claude, "Bash", kotlin, "1 passed", false)
                .expect("python -m pytest is a check")
                .0,
            CheckKind::Tests
        );
        let opener = serde_json::json!({
            "command": "cargo test <<'EOF'\ncargo build\nEOF"
        })
        .to_string();
        assert_eq!(
            classify_check(
                ProviderId::Claude,
                "Bash",
                &opener,
                "test result: ok. 0 failed",
                false
            )
            .expect("the command before a heredoc is a check")
            .0,
            CheckKind::Tests
        );

        // Text in a denied command's arguments never confirms a reported check.
        let grep = shell_turn(
            &[("grep cargo test src/lib.rs", "ok", false)],
            Some("pass | tests | Tests | cargo test"),
        );
        let data = extract(&grep, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1);
        assert_eq!(
            data.checks[0].status,
            CheckStatus::NotConfirmed,
            "grep arguments are data, not a cargo test run"
        );

        let script = shell_turn(
            &[("./check.sh", "ok", false)],
            Some("pass | project | All | ./check.sh"),
        );
        let data = extract(
            &script,
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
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
            })
            .collect();
        let items = closed_items(&rows, &statuses);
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
            };
            let one = closed_items(&[row(0)], &[status]);
            assert!(one[0].label.starts_with("1 "), "{}", one[0].label);
            assert_eq!(one[0].tooltip, "check 0", "the names stay in the tip");
            let rows: Vec<CheckRow> = (0..5).map(row).collect();
            let group = closed_items(&rows, &[status; 5]);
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
    fn a_pass_after_a_failure_says_it_was_failing() {
        let fail = ("cargo test", "test result: FAILED. 1 failed", true);
        let pass = ("cargo test", "test result: ok. 3 passed; 0 failed", false);
        let report = "pass | tests | Tests | cargo test";
        let checks = |turn: Vec<Message>| {
            extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new()).checks
        };
        let rows = checks(shell_turn(&[fail, pass], None));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, CheckStatus::Passed);
        assert!(rows[0].was_failing, "without a report");
        let rows = checks(shell_turn(&[fail, pass], Some(report)));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, CheckStatus::Passed);
        assert!(rows[0].was_failing, "with a report");

        let rows = checks(shell_turn(&[pass], None));
        assert!(!rows[0].was_failing, "pass only");
        let rows = checks(shell_turn(&[pass], Some(report)));
        assert!(!rows[0].was_failing, "pass only with report");

        let rows = checks(shell_turn(
            &[
                ("cargo test -p one", "test result: FAILED. 1 failed", true),
                (
                    "cargo test -p two",
                    "test result: ok. 2 passed; 0 failed",
                    false,
                ),
            ],
            None,
        ));
        assert!(rows.iter().all(|row| !row.was_failing), "another check");

        let rows = checks(shell_turn(&[pass, fail], None));
        assert_eq!(rows[0].status, CheckStatus::Failed);
        assert!(!rows[0].was_failing, "pass then fail");

        let zero = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
        let rows = checks(shell_turn(&[fail, ("cargo test", zero, false)], None));
        assert_eq!(rows[0].status, CheckStatus::Ran);
        assert!(!rows[0].was_failing, "zero tests without report");
        let rows = checks(shell_turn(
            &[fail, ("cargo test", zero, false)],
            Some(report),
        ));
        assert_eq!(rows[0].status, CheckStatus::PassedReported);
        assert!(!rows[0].was_failing, "zero tests with report");

        let rows = extract(
            &shell_turn(&[fail, ("cargo test", "no summary here", false)], None),
            Path::new("/w"),
            ProviderId::Grok,
            &HashSet::new(),
        )
        .checks;
        assert_eq!(rows[0].status, CheckStatus::Ran);
        assert!(!rows[0].was_failing, "ran");
        let rows = checks(shell_turn(
            &[fail, ("./check.sh", "1 test FAILED", false)],
            Some("pass | tests | Tests | ./check.sh"),
        ));
        let reported = rows.iter().find(|row| row.name == "tests").unwrap();
        assert_eq!(reported.status, CheckStatus::PassedReported);
        assert!(!reported.was_failing, "passed reported");

        let build = ("cargo build", "Finished dev", false);
        let rows = checks(shell_turn(&[fail, build], None));
        assert!(rows.iter().all(|row| !row.was_failing), "another kind");
    }

    #[test]
    fn output_call_is_the_latest_matched_run_and_none_when_not_foreground() {
        let pass = ("cargo test", "test result: ok. 3 passed; 0 failed", false);
        let data = extract(
            &shell_turn(&[pass, pass], None),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].output_call.as_deref(), Some("c1"));
        let report = "pass | tests | Tests | cargo test";
        let data = extract(
            &shell_turn(&[pass, pass], Some(report)),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks[0].output_call.as_deref(), Some("c1"));

        let base = OffsetDateTime::UNIX_EPOCH + Duration::seconds(100);
        let mut turn = vec![msg(Role::User, "go", None, None)];
        let payload =
            serde_json::json!({"command": "cargo test", "run_in_background": true}).to_string();
        let mut call = msg(Role::ToolCall, "", Some(("Bash", "bg1")), Some(&payload));
        call.created_at = base;
        let mut result = msg(
            Role::ToolResult,
            "started",
            Some(("Bash", "bg1")),
            Some(r#"{"backgroundTaskId":"task-1"}"#),
        );
        result.created_at = base + Duration::seconds(1);
        turn.push(call);
        turn.push(result);
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude, &HashSet::new());
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].output_call, None, "background");

        let ok = subagent_run(
            "cargo test",
            base,
            true,
            "test result: ok. 5 passed; 0 failed",
        );
        let data = extract(
            &delegated_turn(std::slice::from_ref(&ok), report),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].output_call, None, "subagent");

        let data = extract(
            &shell_turn(&[], Some(report)),
            Path::new("/w"),
            ProviderId::Claude,
            &HashSet::new(),
        );
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::NotConfirmed);
        assert_eq!(data.checks[0].output_call, None, "unobserved");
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
        let Some(ResultCardAction::FixFailed(prompt)) = &h.state().action else {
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
        };
        let items = closed_items(&[row], &[CheckStatus::Passed]);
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
}
