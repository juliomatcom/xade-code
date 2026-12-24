//! The live result card after a finished turn: what its checks did, an optional
//! before/after preview, the files it changed and the next-step buttons.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::RichText;
use time::OffsetDateTime;
use uuid::Uuid;
use xade_core::{Message, ProviderId, Role};

use crate::chat::changes_summary::{self, FileChange, ReviewState, Source};
use crate::chat::checks::{
    self, CheckRow, CheckStatus, ChecksBlock, ReportedCheck, ReportedStatus,
};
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
    /// When the tool call started.
    pub started_at: OffsetDateTime,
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
    /// Valid reported rows cut by the parser cap.
    pub checks_cut: usize,
    /// The model marked the turn with the `view` marker (and no check lines).
    pub view: bool,
    /// The model marked the turn with the `off` marker.
    pub checks_off: bool,
    /// The turn's reply has a checks report.
    pub reported: bool,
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
pub fn reply_is_only_checks(turn: &[Message]) -> bool {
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
    /// Turn session checks on or off from the card's shield switch.
    SetChecksEnabled(bool),
}

/// Per-turn result data, keyed by `(last message id, turn len)`.
#[derive(Default)]
pub struct ResultCardCache(HashMap<(Uuid, usize), TurnResultData>);

static EMPTY: TurnResultData = TurnResultData {
    checks: Vec::new(),
    checks_cut: 0,
    view: false,
    checks_off: false,
    reported: false,
    saw_failure: false,
    before_after: None,
    last_visual: None,
    last_picture: None,
};

impl ResultCardCache {
    /// The result data of a finished `turn`, computed once.
    pub fn get(&mut self, turn: &[Message], cwd: &Path, provider: ProviderId) -> &TurnResultData {
        let Some(last) = turn.last() else {
            return &EMPTY;
        };
        self.0
            .entry((last.id, turn.len()))
            .or_insert_with(|| extract(turn, cwd, provider))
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
            }
            if has_checks && has_files {
                height += 6.0;
            }
            if has_files {
                height += changes_summary::files_expanded_height(files);
            }
        }
    }
    height
}

fn checks_expanded_height(rows: usize, cut: usize) -> f32 {
    let mut height = 4.0 + rows as f32 * 22.0;
    if cut > 0 {
        height += 2.0 + 16.0;
    }
    height
}

fn extract(turn: &[Message], cwd: &Path, provider: ProviderId) -> TurnResultData {
    let observed = observed_shell_checks(turn, provider);
    let (view, checks_off, report) = extract_checks_report(turn);
    let checks_cut = report.as_ref().map_or(0, |report| report.cut);
    let reported = report.is_some();
    let checks = resolve_checks(report.map(|report| report.checks), &observed);
    let saw_failure = checks.iter().any(|row| row.status == CheckStatus::Failed);
    let (before_after, last_visual, last_picture) = visuals(turn, cwd);
    TurnResultData {
        checks,
        checks_cut,
        view,
        checks_off,
        reported,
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

/// Every shell tool call in the turn. Ordinary commands stay for matching reported checks;
/// recognition (`kind`) marks the commands that can stand in for checks on their own.
fn observed_shell_checks(turn: &[Message], provider: ProviderId) -> Vec<ObservedCheck> {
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
        if !xade_runtime::is_shell_tool(tool) {
            continue;
        }
        let Some(id) = call.tool_use_id.as_deref() else {
            continue;
        };
        let Some(result) = results.get(id) else {
            continue;
        };
        let payload = call.tool_payload_json.as_deref().unwrap_or_default();
        let Some((command, background)) = shell_command(tool, payload) else {
            continue;
        };
        let outcome = observe_outcome(
            provider,
            tool,
            payload,
            &command,
            background,
            &result.content_text,
            result.is_error,
            result.tool_payload_json.as_deref(),
        );
        let tokens = command_tokens(&command);
        let kind = detect_command(&command).map(|(kind, _)| kind);
        let raw_segments = split_segments(&command);
        let compound = raw_segments.len() > 1;
        let trusted = outcome == CheckOutcome::Passed
            && all_and_joined(&command)
            && trusted_exit(provider, result.tool_payload_json.as_deref());
        let mut segments = Vec::new();
        let mut segment_outcomes = Vec::new();
        let mut segment_exact = Vec::new();
        let mut outcome = outcome;
        let whole = outcome;
        for (i, &raw) in raw_segments.iter().enumerate() {
            let segment = matching_tokens(raw);
            if segment.is_empty() || !is_command_segment(raw) {
                continue;
            }
            let printed = (!background)
                .then(|| printed_exit(&command, &raw_segments, i, &result.content_text))
                .flatten()
                // A zero next to failure text proves nothing.
                .filter(|code| *code != 0 || !shows_failure(&result.content_text));
            segment_exact.push(printed.is_some());
            if printed.is_some_and(|code| code != 0) && segment_detect(raw).is_some() {
                outcome = CheckOutcome::Failed;
            }
            let segment_outcome = if let Some(code) = printed {
                if code == 0 {
                    CheckOutcome::Passed
                } else {
                    CheckOutcome::Failed
                }
            } else if whole != CheckOutcome::Passed || trusted {
                whole
            } else if let Some((kind, runner)) = segment_detect(raw) {
                if has_success_marker(kind, runner, &result.content_text) {
                    CheckOutcome::Passed
                } else {
                    CheckOutcome::Ran
                }
            } else {
                CheckOutcome::Ran
            };
            segments.push(segment);
            segment_outcomes.push(segment_outcome);
        }
        let check = ObservedCheck {
            normalized_cmd: normalize_command(&command),
            tokens,
            segments,
            segment_outcomes,
            segment_exact,
            kind,
            compound,
            command,
            outcome,
            started_at,
        };
        observed.push(check);
    }
    observed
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
fn shell_command(_tool: &str, payload_json: &str) -> Option<(String, bool)> {
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let command = xade_runtime::shell_command(&payload)?.to_string();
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
) -> CheckOutcome {
    if is_error || structured_exit_code(structured_json).is_some_and(|code| code != 0) {
        return CheckOutcome::Failed;
    }
    if background || background_task(structured_json) {
        return CheckOutcome::Ran;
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
    if unmasked(command) && trusted_exit(provider, structured_json) {
        return CheckOutcome::Passed;
    }
    CheckOutcome::Ran
}

/// Whether an exit-free result proves the command succeeded. Claude and Codex report a real
/// error state; Antigravity and OpenCode/Local are trusted only with a structured `exit_code` of
/// 0, because a timeout moves the command to the background with no exit code.
/// Claude Bash calls moved to the background by a timeout report a `backgroundTaskId` in
/// `tool_use_result` even without `run_in_background`; they are running, not passed.
fn background_task(structured_json: Option<&str>) -> bool {
    let Some(value) =
        structured_json.and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
    else {
        return false;
    };
    value
        .get("backgroundTaskId")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|id| !id.trim().is_empty())
}

fn trusted_exit(provider: ProviderId, structured_json: Option<&str>) -> bool {
    match provider {
        ProviderId::Claude | ProviderId::Codex => true,
        ProviderId::Antigravity | ProviderId::OpenCode | ProviderId::Local => {
            structured_exit_code(structured_json) == Some(0)
        }
        ProviderId::Grok | ProviderId::Copilot => false,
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
                };
                rows.push(CheckRow {
                    status,
                    name: checks::short_command(&obs.command),
                    description: String::new(),
                    detail: obs.command.clone(),
                    detail_is_command: true,
                    started_at,
                });
            }
        }
        Some(report) => {
            let entries: Vec<(ReportedStatus, Vec<String>, String)> = report
                .iter()
                .filter(|check| matches!(check.status, ReportedStatus::Pass | ReportedStatus::Fail))
                .map(|check| {
                    let tokens = matching_tokens(&check.detail);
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
                        let (status, started_at) = match latest {
                            None => (CheckStatus::NotConfirmed, None),
                            Some(matched) => match matched.outcome {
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
                            },
                        };
                        rows.push(CheckRow {
                            status,
                            name,
                            description,
                            detail,
                            detail_is_command: true,
                            started_at,
                        });
                    }
                    ReportedStatus::Fail => {
                        rows.push(CheckRow {
                            status: CheckStatus::Failed,
                            name,
                            description,
                            detail,
                            detail_is_command: true,
                            started_at: latest.map(|matched| matched.obs.started_at),
                        });
                    }
                    ReportedStatus::Skip => rows.push(CheckRow {
                        status: CheckStatus::NotRun,
                        name,
                        description,
                        detail,
                        detail_is_command: false,
                        started_at: None,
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
            for obs in latest_recognized
                .into_iter()
                .filter(|o| o.outcome == CheckOutcome::Failed)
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
                if covered_by_fail || covered_by_pass {
                    continue;
                }
                if observed_fixed(obs, observed, Some(report.as_slice())) {
                    continue;
                }
                rows.push(CheckRow {
                    status: CheckStatus::Failed,
                    name: checks::short_command(&obs.command),
                    description: String::new(),
                    detail: obs.command.clone(),
                    detail_is_command: true,
                    started_at: Some(obs.started_at),
                });
            }
        }
    }
    checks::order_rows(&mut rows);
    rows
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
    match later.outcome {
        CheckOutcome::Passed => true,
        CheckOutcome::Failed => false,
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

/// Whether a failed observed check was fixed by a later passing run of the same check.
fn observed_fixed(
    obs: &ObservedCheck,
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) -> bool {
    let failed = check_segments(obs);
    if failed.is_empty() {
        return false;
    }
    observed.iter().any(|later| {
        later.started_at > obs.started_at
            && later.kind == obs.kind
            && later_passes(later, observed, report)
            && {
                let passed = check_segments(later);
                failed
                    .iter()
                    .all(|fail| passed.iter().any(|pass| same_check(fail, pass)))
            }
    })
}

/// Normalized tokens of one shell segment: no redirections, env assignments or launcher prefix.
fn matching_tokens(command: &str) -> Vec<String> {
    let tokens = command_tokens(command);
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
    let mut steps: Vec<Vec<String>> = split_segments(reported)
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
    let command = xade_runtime::shell_command(&payload)?.to_string();
    let background = payload
        .get("run_in_background")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let (kind, runner) = detect_command(&command)?;
    let outcome = if is_error
        || structured_exit_code(structured_json).is_some_and(|code| code != 0)
        || has_failure_marker(runner, result_text)
    {
        CheckOutcome::Failed
    } else if background || background_task(structured_json) {
        CheckOutcome::Ran
    } else if has_success_marker(kind, runner, result_text)
        || (unmasked(&command) && trusted_exit(provider, structured_json))
    {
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
    Unknown,
}

const DENIED_PROGRAMS: &[&str] = &[
    "rg", "grep", "echo", "cat", "sed", "git", "printf", "awk", "perl", "find", "ls", "head",
    "tail", "tee", "cut", "sort", "tr", "xargs",
];

/// Whether a shell segment is a real command, not text in arguments of grep, sed, git or a
/// python `-c` script.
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
        return false;
    }
    if program.to_ascii_lowercase().starts_with("python") {
        for word in &words[start + 1..] {
            if !word.starts_with('-') || word == "-" {
                break;
            }
            if !word.starts_with("--") && word.chars().skip(1).any(|c| c == 'c') {
                return false;
            }
            if word == "-m" || word.chars().skip(1).any(|c| c == 'm') {
                break;
            }
        }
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
        if program.eq_ignore_ascii_case("npx") {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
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
    let at = |i: usize| words.get(i).map(String::as_str);
    let is = |i: usize, word: &str| at(i).is_some_and(|t| t.eq_ignore_ascii_case(word));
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
    } else if program.eq_ignore_ascii_case("unittest") {
        return Some((CheckKind::Tests, Runner::Unknown));
    } else if program.eq_ignore_ascii_case("npm") {
        if is(1, "test") || (is(1, "run") && is(2, "test")) {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if is(1, "run") && is(2, "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["pnpm", "yarn"]
        .into_iter()
        .any(|word| program.eq_ignore_ascii_case(word))
    {
        if is(1, "test") || (is(1, "run") && is(2, "test")) {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if is(1, "build") || (is(1, "run") && is(2, "build")) {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["rspec", "phpunit", "playwright", "cypress"]
        .into_iter()
        .any(|word| program.eq_ignore_ascii_case(word))
    {
        return Some((CheckKind::Tests, Runner::Unknown));
    } else if program.eq_ignore_ascii_case("go") {
        if is(1, "test") {
            return Some((CheckKind::Tests, Runner::Unknown));
        }
        if is(1, "build") {
            return Some((CheckKind::Build, Runner::Unknown));
        }
    } else if ["tsc", "make", "rustc", "xcodebuild"]
        .into_iter()
        .any(|word| program.eq_ignore_ascii_case(word))
        || (program.eq_ignore_ascii_case("cmake") && is(1, "--build"))
        || (["swift", "gradle"]
            .into_iter()
            .any(|word| program.eq_ignore_ascii_case(word))
            && is(1, "build"))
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
        Runner::Unknown => false,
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
        Runner::Unknown => false,
    }
}

fn line_has(text: &str, prefix: &str, needle: &str) -> bool {
    text.lines()
        .any(|line| line.contains(prefix) && line.contains(needle))
}

/// Every command separator is `&&` (no pipe, `;`, lone `&` or newline).
fn all_and_joined(command: &str) -> bool {
    unmasked(command)
}

/// No pipe, semicolon, lone ampersand or newline; `&&` is allowed.
fn unmasked(command: &str) -> bool {
    if command
        .chars()
        .any(|c| matches!(c, '|' | ';' | '\n' | '\r'))
    {
        return false;
    }
    let bytes = command.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if bytes.get(i + 1) != Some(&b'&') {
                return false;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    true
}

/// `(path, deleted)` pairs of a finished turn's files. Non-deleted files use their newest mtime;
/// a deleted file has none, so its edit counts as when the turn's comparison arrived.
pub fn newest_edit_time(files: &[(PathBuf, bool)], arrival: OffsetDateTime) -> OffsetDateTime {
    files
        .iter()
        .filter_map(|(path, deleted)| {
            if *deleted {
                Some(arrival)
            } else {
                std::fs::metadata(path)
                    .and_then(|m| m.modified())
                    .ok()
                    .map(OffsetDateTime::from)
                    .or(Some(arrival))
            }
        })
        .max()
        .unwrap_or(arrival)
}

/// Everything one card draw takes from the conversation.
pub struct CardView<'a> {
    /// The finished turn's last message id.
    pub id: Uuid,
    pub data: &'a TurnResultData,
    pub cwd: &'a Path,
    pub workspace_last_edit: Option<OffsetDateTime>,
    pub app_started_at: OffsetDateTime,
    pub files: &'a [FileChange],
    pub source: Source,
    pub reviewers: &'a [(ProviderId, &'static str)],
    pub review: ReviewState<'a>,
    pub owner: ShaderOwner,
    pub mode: CardMode,
    /// The session's checks switch state.
    pub checks_enabled: bool,
    /// Whether this card is the current one with the shield switch in its checks row.
    pub show_checks_switch: bool,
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
const CHECK_DOT_GAP: f32 = 5.0;
const CHECK_ITEM_GAP: f32 = 14.0;
const FILES_TOTALS_GAP: f32 = 14.0;
const NARROW_ROW: f32 = 380.0;

/// Right-to-left pixel geometry of the row's right-hand controls.
struct RowLayout {
    arrow: egui::Rect,
    shield: Option<egui::Rect>,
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
    has_shield: bool,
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
    let shield = if has_shield {
        cursor -= changes_summary::CARD_GAP;
        let rect = icon(cursor);
        cursor = rect.left();
        Some(rect)
    } else {
        None
    };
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
        shield,
        review,
        files: [files_rect, added_rect, removed_rect],
        left_edge: files_rect.left(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClosedState {
    Failed,
    OutOfDate,
    NotConfirmed,
    NotRun,
    Passed,
}

fn closed_state(status: CheckStatus) -> ClosedState {
    match status {
        CheckStatus::Failed => ClosedState::Failed,
        CheckStatus::Passed => ClosedState::Passed,
        CheckStatus::OutOfDate => ClosedState::OutOfDate,
        CheckStatus::NotRun => ClosedState::NotRun,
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
    }
}

/// One dot and its text on the closed row. The dot alone carries the status; `accessible` and
/// `tooltip` name it in words.
struct ClosedItem {
    status: CheckStatus,
    label: String,
    short_label: Option<String>,
    accessible: String,
    tooltip: String,
    count: usize,
    rows: Vec<usize>,
}

fn closed_items(rows: &[CheckRow], statuses: &[CheckStatus]) -> Vec<ClosedItem> {
    let t = &crate::i18n::t().chat;
    let mut groups: Vec<(ClosedState, Vec<usize>)> = Vec::new();
    for (i, status) in statuses.iter().enumerate() {
        let state = closed_state(*status);
        if let Some((_, idxs)) = groups.iter_mut().find(|(s, _)| *s == state) {
            idxs.push(i);
        } else {
            groups.push((state, vec![i]));
        }
    }
    groups.sort_by_key(|(state, _)| match state {
        ClosedState::Failed => 0,
        ClosedState::Passed => 2,
        _ => 1,
    });
    let mut items = Vec::new();
    for (state, mut idxs) in groups {
        if state == ClosedState::Failed {
            idxs.sort_by(|&a, &b| rows[a].name.cmp(&rows[b].name));
            if idxs.len() > 3 {
                let full = (t.checks_group_failed)(idxs.len());
                let mut tooltip = full.clone();
                for &i in &idxs {
                    tooltip.push('\n');
                    tooltip.push_str(&rows[i].name);
                }
                items.push(ClosedItem {
                    status: CheckStatus::Failed,
                    label: (t.checks_group)(idxs.len()),
                    short_label: Some(idxs.len().to_string()),
                    accessible: full,
                    tooltip,
                    count: idxs.len(),
                    rows: idxs,
                });
            } else {
                for i in idxs {
                    let name = checks::badge_name(&rows[i].name);
                    let accessible = (t.checks_failed_name)(&name);
                    items.push(ClosedItem {
                        status: CheckStatus::Failed,
                        label: name,
                        short_label: None,
                        accessible,
                        tooltip: checks::row_tooltip(&rows[i], CheckStatus::Failed),
                        count: 1,
                        rows: vec![i],
                    });
                }
            }
            continue;
        }
        if idxs.len() > 3 {
            let full = match state {
                ClosedState::Passed => (t.checks_group_passed)(idxs.len()),
                ClosedState::OutOfDate => (t.checks_group_out_of_date)(idxs.len()),
                ClosedState::NotConfirmed => (t.checks_group_not_confirmed)(idxs.len()),
                ClosedState::NotRun => (t.checks_group_not_run)(idxs.len()),
                ClosedState::Failed => unreachable!(),
            };
            let mut tooltip = full.clone();
            for &i in &idxs {
                tooltip.push('\n');
                tooltip.push_str(&rows[i].name);
            }
            items.push(ClosedItem {
                status: closed_state_status(state),
                label: (t.checks_group)(idxs.len()),
                short_label: Some(idxs.len().to_string()),
                accessible: full,
                tooltip,
                count: idxs.len(),
                rows: idxs,
            });
        } else {
            for i in idxs {
                let name = checks::badge_name(&rows[i].name);
                items.push(ClosedItem {
                    status: statuses[i],
                    label: name,
                    short_label: None,
                    accessible: format!("{}: {}", checks::status_line(statuses[i]), rows[i].name),
                    tooltip: checks::row_tooltip(&rows[i], statuses[i]),
                    count: 1,
                    rows: vec![i],
                });
            }
        }
    }
    items
}

fn closed_item_width(ui: &egui::Ui, label: &str) -> f32 {
    CHECK_DOT + CHECK_DOT_GAP + text_width(ui, label, &body_font(ui))
}

fn fit_closed(
    widths: &[f32],
    counts: &[usize],
    cut: usize,
    avail: f32,
    plus_width: impl Fn(usize, usize) -> f32,
) -> usize {
    for k in (0..=widths.len()).rev() {
        let shown: f32 = widths[..k].iter().sum::<f32>()
            + if k > 0 {
                CHECK_ITEM_GAP * (k - 1) as f32
            } else {
                0.0
            };
        let hidden: usize = counts[k..].iter().sum::<usize>() + cut;
        let plus = if hidden > 0 {
            CHECK_ITEM_GAP + plus_width(k, hidden)
        } else {
            0.0
        };
        if shown + plus <= avail {
            return k;
        }
    }
    0
}

/// A closed-row mark: its color, and whether it is a ring instead of a dot.
struct CheckLook {
    dot: egui::Color32,
    hollow: bool,
}

fn check_look(status: CheckStatus) -> CheckLook {
    let dot = match status {
        CheckStatus::Failed => theme::danger(),
        CheckStatus::Passed => theme::ok(),
        CheckStatus::OutOfDate => theme::warn(),
        CheckStatus::PassedReported
        | CheckStatus::NotConfirmed
        | CheckStatus::Ran
        | CheckStatus::NotRun => theme::text_muted(),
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

fn paint_closed_item(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    item: &ClosedItem,
    label: &str,
) {
    let look = check_look(item.status);
    let accessible = item.accessible.clone();
    let response = ui.interact(rect, id, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &accessible));
    response.on_hover_text(item.tooltip.clone());

    paint_check_mark(ui, rect, look.dot, look.hollow);
    let painter = ui.painter().with_clip_rect(rect);
    let galley = painter.layout_no_wrap(label.to_owned(), body_font(ui), theme::text());
    let pos = egui::pos2(
        rect.left() + CHECK_DOT + CHECK_DOT_GAP,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(pos, galley, theme::text());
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
) -> bool {
    let response = ui.interact(rect, id, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, off_text));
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

fn show_full_content(ui: &mut egui::Ui, view: &CardView<'_>, open: &mut bool) -> ContentOut {
    let t = &crate::i18n::t().chat;
    let mut out = ContentOut::default();
    let statuses: Vec<CheckStatus> = view
        .data
        .checks
        .iter()
        .map(|row| row.shown_status(view.workspace_last_edit, view.app_started_at))
        .collect();
    let off = view.data.checks_off || !view.checks_enabled;
    let review_width = changes_summary::review_icon_width(ui, view.review, view.reviewers);
    let has_shield = view.show_checks_switch;
    let (added, removed) = view
        .files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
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
    let mut layout = layout_right(
        ui,
        inner,
        added,
        removed,
        &files_visual,
        review_width,
        has_shield,
    );
    if files_visual == full_files
        && layout.left_edge - changes_summary::CARD_GAP < inner.left() + 24.0
    {
        files_visual = number_only;
        layout = layout_right(
            ui,
            inner,
            added,
            removed,
            &files_visual,
            review_width,
            has_shield,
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
    if view.data.checks.is_empty() {
        if off {
            let width = CHECK_DOT + CHECK_DOT_GAP + text_width(ui, t.checks_off, &body_font(ui));
            let rect = egui::Rect::from_min_size(
                egui::pos2(left_rect.left(), row_rect.center().y - 12.0),
                egui::vec2(width.min(left_rect.width()), 24.0),
            );
            checks_off_rect = Some(rect);
            if checks_off_item(
                ui,
                rect,
                egui::Id::unique(("result_checks_off", view.id)),
                t.checks_off,
                t.checks_run_once_tip,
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
        let counts: Vec<usize> = items.iter().map(|item| item.count).collect();
        // "+N" gets a red dot while it hides a failed check.
        let hides_failed = |shown: usize| {
            items[shown..]
                .iter()
                .any(|item| item.status == CheckStatus::Failed)
        };
        let plus_width = |shown: usize, hidden: usize| {
            let text = format!("+{hidden}");
            if hides_failed(shown) {
                closed_item_width(ui, &text)
            } else {
                text_width(ui, &text, &body_font(ui))
            }
        };
        let mut labels: Vec<String> = items.iter().map(|item| item.label.clone()).collect();
        let mut widths: Vec<f32> = labels
            .iter()
            .map(|label| closed_item_width(ui, label))
            .collect();
        let mut shown = fit_closed(
            &widths,
            &counts,
            view.data.checks_cut,
            left_rect.width(),
            plus_width,
        );
        if shown < items.len() {
            let short_labels: Vec<String> = items
                .iter()
                .map(|item| {
                    item.short_label
                        .clone()
                        .unwrap_or_else(|| item.label.clone())
                })
                .collect();
            if short_labels != labels {
                let short_widths: Vec<f32> = short_labels
                    .iter()
                    .map(|label| closed_item_width(ui, label))
                    .collect();
                labels = short_labels;
                widths = short_widths;
                shown = fit_closed(
                    &widths,
                    &counts,
                    view.data.checks_cut,
                    left_rect.width(),
                    plus_width,
                );
            }
        }
        let hidden = counts[shown..].iter().sum::<usize>() + view.data.checks_cut;
        let plus_w = plus_width(shown, hidden);
        let mut x = left_rect.left();
        for (i, item) in items.iter().take(shown).enumerate() {
            let width = widths[i];
            let rect = egui::Rect::from_min_size(
                egui::pos2(x, row_rect.center().y - 10.0),
                egui::vec2(width, 20.0),
            );
            paint_closed_item(
                ui,
                rect,
                egui::Id::unique(("result_check", view.id, i)),
                item,
                &labels[i],
            );
            x += width + CHECK_ITEM_GAP;
        }
        let mut hidden_rows: Vec<usize> = items[shown..]
            .iter()
            .flat_map(|item| item.rows.iter().copied())
            .collect();
        hidden_rows.sort_unstable();
        if hidden > 0 && left_rect.width() > 0.0 {
            let failed = hides_failed(shown);
            let color = theme::text_muted();
            let plus_text = format!("+{hidden}");
            let rect = egui::Rect::from_min_size(
                egui::pos2(x, row_rect.center().y - 10.0),
                egui::vec2(plus_w.min((left_rect.right() - x).max(0.0)), 20.0),
            );
            if rect.width() > 0.0 {
                let label = if failed {
                    format!("+{hidden} {}", t.checks_failed)
                } else {
                    plus_text.clone()
                };
                let mut lines: Vec<String> = hidden_rows
                    .iter()
                    .take(10)
                    .map(|&i| {
                        format!(
                            "{}: {}",
                            checks::status_line(statuses[i]),
                            view.data.checks[i].name
                        )
                    })
                    .collect();
                if view.data.checks_cut > 0 {
                    lines.push((t.checks_cut)(view.data.checks_cut));
                }
                let tooltip = lines.join("\n");
                let response = ui.interact(
                    rect,
                    egui::Id::unique(("result_check_plus", view.id)),
                    egui::Sense::hover(),
                );
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
                response.on_hover_text(tooltip);
                let painter = ui.painter().with_clip_rect(rect);
                let galley = painter.layout_no_wrap(plus_text, body_font(ui), color);
                let mut text_x = rect.left();
                if failed {
                    paint_check_mark(ui, rect, theme::danger(), false);
                    text_x += CHECK_DOT + CHECK_DOT_GAP;
                }
                painter.galley(
                    egui::pos2(text_x, rect.center().y - galley.size().y / 2.0),
                    galley,
                    color,
                );
            }
        }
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
    if let Some(shield_rect) = layout.shield {
        if let Some(on) = checks::shield_button(
            ui,
            shield_rect,
            egui::Id::unique(("result_checks_switch", view.id)),
            view.checks_enabled,
        ) {
            out.action = Some(ResultCardAction::SetChecksEnabled(on));
        }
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
            || layout.shield.is_some_and(|r| r.contains(pos))
            || layout.arrow.contains(pos)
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
        let [r, g, b, a] = theme::text().to_srgba_unmultiplied();
        let divider =
            egui::Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * 0.15).round() as u8);
        ui.painter().hline(
            row_rect.x_range(),
            row_rect.bottom(),
            egui::Stroke::new(1.0, divider),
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
                        checks::show_expanded_rows(
                            ui,
                            rows,
                            view.data.checks_cut,
                            view.workspace_last_edit,
                            view.app_started_at,
                        );
                    }
                    if has_checks && has_files {
                        ui.add_space(6.0);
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

        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        // `cargo fmt --all` rewrote the file while the batch ran.
        let edited = Some(base + Duration::seconds(102));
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
                false,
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
                false,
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
                false,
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
                ProviderId::Claude,
                "Bash",
                r#"{"command":"jest"}"#,
                "FAIL src/a.test.ts\nTests: 1 failed, 2 total",
                false
            )
            .unwrap()
            .1,
            CheckOutcome::Failed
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
    fn structured_exit_code_is_required_for_antigravity_opencode_and_local_trust() {
        let status =
            |provider: ProviderId, command: &str, output: &str, structured: Option<&str>| {
                let mut turn = shell_turn(&[(command, output, false)], None);
                for m in &mut turn {
                    if m.role == Role::ToolResult {
                        m.tool_payload_json = structured.map(str::to_string);
                    }
                }
                extract(&turn, Path::new("/w"), provider).checks[0].status
            };
        for provider in [
            ProviderId::Antigravity,
            ProviderId::OpenCode,
            ProviderId::Local,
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
        assert_eq!(
            status(
                ProviderId::Grok,
                "cargo build",
                "some output",
                Some(r#"{"exit_code":0}"#)
            ),
            CheckStatus::Ran
        );
    }

    #[test]
    fn claude_background_task_from_timeout_is_ran_not_passed() {
        let status = |structured: Option<&str>| {
            let mut turn = shell_turn(&[("cargo build", "", false)], None);
            for m in &mut turn {
                if m.role == Role::ToolResult {
                    m.tool_payload_json = structured.map(str::to_string);
                }
            }
            extract(&turn, Path::new("/w"), ProviderId::Claude).checks[0].status
        };
        assert_eq!(status(None), CheckStatus::Passed);
        assert_eq!(
            status(Some(r#"{"stdout":"","stderr":""}"#)),
            CheckStatus::Passed
        );
        assert_eq!(
            status(Some(r#"{"backgroundTaskId":"task-1"}"#)),
            CheckStatus::Ran
        );
        assert_eq!(
            status(Some(r#"{"backgroundTaskId":""}"#)),
            CheckStatus::Passed,
            "empty id is not a background task"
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Grok);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks[0].status, CheckStatus::NotConfirmed);

        // A marker-green segment is only that segment unless the whole chain is trusted `&&`.
        let two = "pass | linter | Style clean | cargo fmt --check\n\
                   pass | tests | Tests pass | cargo test";
        let ok = "test result: ok. 3 passed; 0 failed";

        let turn = shell_turn(&[("cargo fmt --check; cargo test", ok, false)], Some(two));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(
            row_named(&data, "linter").status,
            CheckStatus::PassedReported
        );
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);

        let turn = shell_turn(&[("cargo fmt --check && cargo test", ok, false)], Some(two));
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&quoted, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&multiple, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].name, "last");
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn checks_report_is_out_of_date_after_an_edit_or_restore() {
        let at = OffsetDateTime::UNIX_EPOCH + Duration::seconds(1_000);
        let app_started = at;
        let c = checks_row(CheckStatus::Passed, Some(at + Duration::seconds(10)));
        assert_eq!(c.shown_status(None, app_started), CheckStatus::Passed);
        assert_eq!(
            c.shown_status(Some(at + Duration::seconds(11)), app_started),
            CheckStatus::OutOfDate
        );
        assert_eq!(
            c.shown_status(Some(at + Duration::seconds(9)), app_started),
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
                .shown_status(Some(at + Duration::seconds(1)), app_started),
            CheckStatus::Failed
        );
        assert_eq!(
            checks_row(CheckStatus::NotRun, Some(at))
                .shown_status(Some(at + Duration::seconds(1)), app_started),
            CheckStatus::NotRun
        );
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&ordinary, Path::new("/w"), ProviderId::Claude);
        assert!(data.checks.is_empty(), "ordinary commands are not checks");
        assert!(
            !data.saw_failure,
            "an ordinary failing command is not a check"
        );

        let empty = shell_turn(&[], None);
        let data = extract(&empty, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, Failed);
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
            let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
            assert_eq!(data.checks[0].status, want, "{ran} / {reported}");
            assert_eq!(data.checks.len(), 1, "{ran}: {:?}", data.checks);
        }
    }

    #[test]
    fn a_fixed_failure_gets_no_row_but_an_unfixed_one_stays_red() {
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", false),
                ("cargo test", "test result: ok. 10 passed; 0 failed", false),
            ],
            Some("pass | tests | All tests pass | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
        assert_eq!(
            data.checks.len(),
            1,
            "the fixed failure gets no row: {:?}",
            data.checks
        );
        assert!(!data.saw_failure, "a fixed failure is not still failed");

        let turn = shell_turn(
            &[("cargo test -p a", "test result: FAILED. 1 failed", false)],
            Some("pass | linter | Style clean | cargo fmt --check"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
                ("cargo test -p a", "test result: FAILED. 1 failed", false),
                ("cargo test", "test result: ok. 10 passed; 0 failed", false),
            ],
            Some("view"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].detail, "cargo test");
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
        assert!(data.view);
        assert!(!data.saw_failure);

        let turn = shell_turn(
            &[("cargo test -p a", "test result: FAILED. 1 failed", false)],
            Some("view"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert!(data.saw_failure);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn a_later_ran_run_with_a_reported_pass_fixes_a_failure() {
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", false),
                ("cargo test -p a 2>&1 | tail -3", "", false),
            ],
            Some("pass | tests | Tests pass | cargo test -p a"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks.len(), 1, "{:?}", data.checks);
        assert_eq!(data.checks[0].status, CheckStatus::PassedReported);
        assert!(!data.saw_failure);
    }

    #[test]
    fn a_reported_pass_that_xade_saw_fail_stays_red() {
        let turn = shell_turn(
            &[("cargo test -p a", "test result: FAILED. 1 failed", false)],
            Some("pass | tests | Tests pass | cargo test -p a"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert!(data.checks_off);
        assert!(data.checks.is_empty());
        assert!(!data.view);
        // Observed failures still come through red even with checks off.
        let turn = shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", false)],
            Some("off"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].name, "cargo test");
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
    }

    #[test]
    fn turn_file_edit_time_uses_mtime_and_arrival_for_deleted_files() {
        let dir = std::env::temp_dir().join(format!("xade-result-card-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "x\n").unwrap();
        let mtime = OffsetDateTime::from(std::fs::metadata(&path).unwrap().modified().unwrap());
        let arrival = mtime + Duration::seconds(30);
        assert_eq!(
            newest_edit_time(&[(path.clone(), false)], arrival),
            mtime,
            "a surviving file's edit time is its mtime, not the comparison arrival"
        );
        assert_eq!(
            newest_edit_time(&[(path.clone(), true)], arrival),
            arrival,
            "a deleted file has no mtime"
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
                Some(newest_edit_time(&[(path, false)], arrival)),
                OffsetDateTime::UNIX_EPOCH
            ),
            CheckStatus::Passed,
            "an edit before the check leaves it fresh"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn view_marker_is_ignored_when_mixed_with_check_lines() {
        let view = vec![
            msg(Role::User, "show me", None, None),
            msg(Role::Assistant, "here\n\n```checks\nview\n```", None, None),
        ];
        let data = extract(&view, Path::new("/w"), ProviderId::Claude);
        assert!(data.view);
        assert!(data.checks.is_empty());
        assert!(!data.saw_failure);

        let failed = shell_turn(
            &[("cargo test", "test result: FAILED. 1 failed", false)],
            Some("view"),
        );
        let data = extract(&failed, Path::new("/w"), ProviderId::Claude);
        assert!(data.view);
        assert!(data.saw_failure);
        assert_eq!(data.checks[0].status, CheckStatus::Failed);

        let failing_rg = shell_turn(&[("rg missing src", "", true)], Some("view"));
        let data = extract(&failing_rg, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&mixed, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&plain, Path::new("/w"), ProviderId::Claude);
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
                },
                CheckRow {
                    status: CheckStatus::Failed,
                    name: "e2e".into(),
                    description: "Runs".into(),
                    detail: "cargo test".into(),
                    detail_is_command: true,
                    started_at: None,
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
                            show_checks_switch: true,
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
                                show_checks_switch: true,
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
    fn row_estimate_uses_the_collapsed_height_and_expands_with_the_file_rows() {
        let base = TurnResultData::default();
        let no_media = MediaCache::default();
        let collapsed_one = row_estimate(&base, 1, false, CardMode::Full, &no_media);
        let collapsed_six = row_estimate(&base, 6, false, CardMode::Full, &no_media);
        assert_eq!(collapsed_one, 42.0);
        assert_eq!(
            collapsed_one, collapsed_six,
            "the list is collapsed by default"
        );
        let open_one = row_estimate(&base, 1, true, CardMode::Full, &no_media);
        let open_six = row_estimate(&base, 6, true, CardMode::Full, &no_media);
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
            row_estimate(&with_picture, 1, false, CardMode::Full, &no_media),
            collapsed_one,
            "a loading picture has no height yet"
        );
        let ready = ready_media(&[(before_key, None), (after_key, None)]);
        assert!(
            row_estimate(&with_picture, 1, false, CardMode::Full, &ready)
                >= collapsed_one + PICTURE_MAX_HEIGHT
        );

        let with_rows = |n: usize| {
            let mut data = base.clone();
            data.checks = (0..n)
                .map(|_| checks_row(CheckStatus::Passed, None))
                .collect();
            row_estimate(&data, 1, false, CardMode::Full, &no_media)
        };
        let with_rows_open = |n: usize| {
            let mut data = base.clone();
            data.checks = (0..n)
                .map(|_| checks_row(CheckStatus::Passed, None))
                .collect();
            row_estimate(&data, 1, true, CardMode::Full, &no_media)
        };
        assert!(
            with_rows_open(1) > with_rows(1),
            "expanded checks are taller"
        );
        assert!(
            with_rows_open(5) > with_rows_open(2),
            "each expanded check row adds height"
        );
        let picture_only = row_estimate(&with_picture, 1, false, CardMode::PictureOnly, &ready);
        assert!(picture_only > PICTURE_MAX_HEIGHT);
        assert!(picture_only < row_estimate(&with_picture, 2, true, CardMode::Full, &ready));
        assert_eq!(
            row_estimate(&with_picture, 0, false, CardMode::PictureOnly, &no_media),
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
                                show_checks_switch: false,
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
        let data = extract(&grep, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&script, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks.len(), 1);
        assert_eq!(data.checks[0].status, CheckStatus::Passed);
    }

    #[test]
    fn the_closed_row_tells_status_by_its_mark_alone() {
        for (status, dot, hollow) in [
            (CheckStatus::Failed, theme::danger(), false),
            (CheckStatus::Passed, theme::ok(), false),
            (CheckStatus::OutOfDate, theme::warn(), false),
            (CheckStatus::NotConfirmed, theme::text_muted(), false),
            (CheckStatus::NotRun, theme::text_muted(), true),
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
            };
            let one = closed_items(&[row(0)], &[status]);
            assert_eq!(one[0].label, "check 0");
            assert_ne!(one[0].accessible, one[0].label, "the words stay in the tip");
            let rows: Vec<CheckRow> = (0..5).map(row).collect();
            let group = closed_items(&rows, &[status; 5]);
            assert_eq!(group.len(), 1);
            assert_eq!(group[0].label, "5 checks");
            assert_eq!(group[0].status, status);
            assert_ne!(group[0].accessible, group[0].label);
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
                        short_label: None,
                        accessible: "lint".into(),
                        tooltip: "lint".into(),
                        count: 1,
                        rows: Vec::new(),
                    };
                    paint_closed_item(ui, rect, egui::Id::unique(("mark", i)), &item, "lint");
                    let rect = rect.translate(egui::vec2(0.0, 300.0));
                    checks_off_item(ui, rect, egui::Id::unique(("off", i)), "off", "tip");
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
        show_checks_switch: bool,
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
                show_checks_switch: true,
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
                                show_checks_switch: true,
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
                show_checks_switch: cfg.card == ShotCard::Result,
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
                                        show_checks_switch: state.show_checks_switch,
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
                                        show_checks_switch: false,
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
                            show_checks_switch: true,
                        },
                    );
                    if let Some(action) = out.action {
                        if let ResultCardAction::SetChecksEnabled(on) = action {
                            state.checks_enabled = on;
                        }
                        state.last_action = Some(action);
                    }
                },
                state,
            );
        h.run_steps(2);
        assert!(h.query_by_label_contains("a.rs").is_none());

        // Clicking a check badge opens the card.
        h.get_by_label("Passed: lint").click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("a.rs").is_some());

        // Clicking the file count closes the card.
        h.get_by_label("1 file").click();
        h.run_steps(2);
        assert!(h.query_by_label_contains("a.rs").is_none());

        // Clicking the shield toggle runs its own action without opening the card.
        h.get_by_label(crate::i18n::EN.chat.checks_switch_on_tip)
            .click();
        h.run_steps(2);
        assert_eq!(
            h.state().last_action,
            Some(ResultCardAction::SetChecksEnabled(false))
        );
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
        let data = extract(&shot, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&pair, Path::new("/w"), ProviderId::Claude);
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
        let data = extract(&only_svg, Path::new("/w"), ProviderId::Claude);
        assert!(!data.has_picture());
        assert!(data.shown_last_visual().is_none());
        assert!(data.suppressed_media(&no_media, CardMode::Full).is_empty());
        assert!(matches!(
            data.last_visual,
            Some((MediaKey::Svg(_), _, Some(_)))
        ));
    }
}
