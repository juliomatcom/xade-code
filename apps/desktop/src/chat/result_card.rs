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

    /// Pictures the full card shows (or will show via its Before/After switch); the message body
    /// skips these while the card is open.
    pub fn suppressed_media(&self) -> Vec<MediaKey> {
        if let Some(ba) = self.shown_before_after() {
            vec![ba.before.clone(), ba.after.clone()]
        } else if let Some((key, _)) = self.shown_last_visual() {
            vec![key.clone()]
        } else {
            Vec::new()
        }
    }

    /// Pictures a picture-only card shows (SVGs included), hidden from the message body.
    pub fn suppressed_media_picture_only(&self) -> Vec<MediaKey> {
        if let Some(ba) = &self.before_after {
            vec![ba.before.clone(), ba.after.clone()]
        } else if let Some((key, _, _)) = &self.last_visual {
            vec![key.clone()]
        } else {
            Vec::new()
        }
    }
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

/// Card layout mode: the full result card, or the picture-only card for `view` / visual turns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardMode {
    Full,
    PictureOnly,
}

/// Row estimate for the virtualized transcript: collapsed file/check rows by default, full
/// rows when expanded, and a smaller picture-only height.
pub fn row_estimate(
    data: &TurnResultData,
    files: usize,
    files_open: bool,
    checks_open: bool,
    mode: CardMode,
) -> f32 {
    if mode == CardMode::PictureOnly {
        let mut height = 24.0 + 26.0 + 4.0 + PICTURE_MAX_HEIGHT;
        if files > 0 {
            height += 12.0 + 24.0;
            if files_open {
                let rows = files.min(5) as f32;
                height += 4.0 + rows * 24.0;
                if files > 5 {
                    height += 28.0;
                }
            }
        }
        return height;
    }
    let mut height = 16.0 + 24.0;
    if data.checks.is_empty() {
        height += 16.0 + 12.0;
    } else if checks_open {
        height += 24.0 + 4.0 + data.checks.len() as f32 * 22.0 + 12.0;
    } else {
        height += 24.0 + 12.0;
    }
    if data.checks_cut > 0 {
        height += 18.0;
    }
    if data.has_picture() {
        height += 12.0 + 260.0 + 40.0;
    }
    if files_open {
        let rows = files.min(5) as f32;
        height += 4.0 + rows * 24.0;
        if files > 5 {
            height += 28.0;
        }
    }
    height
}

fn extract(turn: &[Message], cwd: &Path, provider: ProviderId) -> TurnResultData {
    let observed = observed_shell_checks(turn, provider);
    let (view, checks_off, report) = extract_checks_report(turn);
    let checks_cut = report.as_ref().map_or(0, |report| report.cut);
    let checks = resolve_checks(report.map(|report| report.checks), &observed);
    let saw_failure = checks.iter().any(|row| row.status == CheckStatus::Failed);
    let (before_after, last_visual, last_picture) = visuals(turn, cwd);
    TurnResultData {
        checks,
        checks_cut,
        view,
        checks_off,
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
    for call in turn.iter().filter(|m| m.role == Role::ToolCall) {
        let Some(tool) = call.tool_name.as_deref() else {
            continue;
        };
        if !is_shell_tool(tool) {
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
        for raw in raw_segments {
            let segment = matching_tokens(raw);
            if segment.is_empty() {
                continue;
            }
            let segment_outcome = if outcome != CheckOutcome::Passed || trusted {
                outcome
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
            kind,
            compound,
            command,
            outcome,
            started_at: call.created_at,
        };
        observed.push(check);
    }
    observed
}

/// The shell command and background flag of a tool call payload.
fn shell_command(_tool: &str, payload_json: &str) -> Option<(String, bool)> {
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let command = ["command", "cmd", "CommandLine"]
        .into_iter()
        .find_map(|key| payload.get(key).and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|c| !c.is_empty())?
        .to_string();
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
    if has_uppercase_failed(result_text)
        || has_error_line(result_text)
        || nonzero_failed(result_text)
    {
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
                let fixed = obs.outcome == CheckOutcome::Failed
                    && observed.iter().any(|later| {
                        later.started_at > obs.started_at
                            && later.kind == obs.kind
                            && later.outcome == CheckOutcome::Passed
                    });
                let (status, started_at) = match obs.outcome {
                    CheckOutcome::Failed if fixed => (CheckStatus::OutOfDate, None),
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
            let entries: Vec<(ReportedStatus, Vec<String>)> = report
                .iter()
                .filter(|check| matches!(check.status, ReportedStatus::Pass | ReportedStatus::Fail))
                .map(|check| (check.status, matching_tokens(&check.detail)))
                .filter(|(_, tokens)| !tokens.is_empty())
                .collect();
            for check in report {
                let tokens = matching_tokens(&check.detail);
                let latest = latest_matching(observed, &tokens);
                let name = check.name;
                let description = check.description;
                let detail = check.detail;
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
                                    if matched.obs.compound && matched.obs.tokens != tokens {
                                        (CheckStatus::NotConfirmed, None)
                                    } else {
                                        (CheckStatus::Failed, Some(matched.obs.started_at))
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
                let covered_by_fail = entries.iter().any(|(status, tokens)| {
                    *status == ReportedStatus::Fail
                        && (tokens_contain(&obs.tokens, tokens)
                            || tokens_contain(tokens, &obs.tokens))
                });
                let covered_by_pass = entries.iter().any(|(status, tokens)| {
                    if *status != ReportedStatus::Pass {
                        return false;
                    }
                    let Some(matched) = latest_matching(observed, tokens) else {
                        return false;
                    };
                    matched.obs.command == obs.command
                        && matched.obs.started_at == obs.started_at
                        && !(matched.obs.compound && matched.obs.tokens != *tokens)
                });
                if covered_by_fail || covered_by_pass {
                    continue;
                }
                let fixed = observed.iter().any(|later| {
                    later.started_at > obs.started_at
                        && later.kind == obs.kind
                        && later.outcome == CheckOutcome::Passed
                });
                rows.push(CheckRow {
                    status: if fixed {
                        CheckStatus::OutOfDate
                    } else {
                        CheckStatus::Failed
                    },
                    name: checks::short_command(&obs.command),
                    description: String::new(),
                    detail: obs.command.clone(),
                    detail_is_command: true,
                    started_at: if fixed { None } else { Some(obs.started_at) },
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
}

fn latest_matching<'a>(
    observed: &'a [ObservedCheck],
    reported_tokens: &[String],
) -> Option<ObservedMatch<'a>> {
    if reported_tokens.is_empty() {
        return None;
    }
    observed
        .iter()
        .filter_map(|obs| {
            let outcome = obs
                .segments
                .iter()
                .zip(&obs.segment_outcomes)
                .find(|(segment, _)| *segment == reported_tokens)
                .map(|(_, outcome)| *outcome)?;
            Some(ObservedMatch { obs, outcome })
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
fn command_tokens(command: &str) -> Vec<String> {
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
    if !is_shell_tool(tool_name) {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    let command = ["command", "cmd", "CommandLine"]
        .into_iter()
        .find_map(|key| payload.get(key).and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|c| !c.is_empty())?
        .to_string();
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

fn is_shell_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "bash"
            | "shell"
            | "sh"
            | "zsh"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "run_command"
            | "run_shell_command"
            | "shell_command"
            | "execute_command"
            | "executecommand"
            | "terminal"
            | "command"
            | "exec"
            | "execute"
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Runner {
    Cargo,
    Pytest,
    JsTest,
    Unknown,
}

const DENIED_PROGRAMS: &[&str] = &["rg", "grep", "echo", "cat", "sed", "git"];

/// Splits a shell command on `&&`, `||`, `;`, `|` and newlines, keeping quoted text together.
fn split_segments(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut quote: Option<u8> = None;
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
            }
            _ => i += 1,
        }
    }
    out.push(&command[start..]);
    out.into_iter().filter(|s| !s.trim().is_empty()).collect()
}

/// Shell-like word splitting of one segment, stripping quotes and handling escapes.
fn shell_words(segment: &str) -> Vec<String> {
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

fn is_env_assignment(word: &str) -> bool {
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
fn command_start(words: &[String]) -> Option<usize> {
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

fn detect_command(command: &str) -> Option<(CheckKind, Runner)> {
    let mut first = None;
    let mut tests = None;
    for segment in split_segments(command) {
        let Some(found) = segment_detect(segment) else {
            continue;
        };
        if found.0 == CheckKind::Tests && tests.is_none() {
            tests = Some(found);
        }
        if first.is_none() {
            first = Some(found);
        }
    }
    tests.or(first)
}

/// The check kind and runner of one shell segment, if it is a build/test command.
fn segment_detect(segment: &str) -> Option<(CheckKind, Runner)> {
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
        // If `failed` is followed by a number, that number belongs to it.
        let mut j = after_spaces;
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

#[derive(Clone)]
struct PictureSpec {
    key: MediaKey,
    title: String,
    source: Option<String>,
    /// Both sides when the picture is a Before/After pair; `key` is the selected side.
    before_after: Option<(MediaKey, MediaKey)>,
}

const PICTURE_MAX_HEIGHT: f32 = 240.0;

/// Right-to-left layout, so visual order is Zoom, Point & Fix, Open in window, flush right.
fn picture_buttons(
    ui: &mut egui::Ui,
    spec: &PictureSpec,
    zoom: &mut Option<PictureSpec>,
    point: &mut Option<PictureSpec>,
    open_window: &mut Option<PictureSpec>,
) {
    let t = &crate::i18n::t().chat;
    if controls::labeled_icon_button(ui, icons::EXTERNAL_LINK, t.rich_canvas_open_window).clicked()
    {
        *open_window = Some(spec.clone());
    }
    if controls::labeled_icon_button(ui, icons::COMPUTER, t.point_and_fix).clicked() {
        *point = Some(spec.clone());
    }
    if controls::labeled_icon_button(ui, icons::ZOOM, t.rich_zoom).clicked() {
        *zoom = Some(spec.clone());
    }
}

fn draw_picture(
    ui: &mut egui::Ui,
    media: &MediaCache,
    spec: &PictureSpec,
    zoom: &mut Option<PictureSpec>,
) {
    let t = &crate::i18n::t().chat;
    media.show(ui.ctx(), &spec.key, false, spec.source.as_deref());
    match media.state(&spec.key, false) {
        Some(MediaState::Ready { texture, size, .. }) => {
            let size = size.max(egui::vec2(1.0, 1.0));
            let room = egui::vec2(ui.available_width(), PICTURE_MAX_HEIGHT);
            let scale = (room.x / size.x).min(room.y / size.y).max(0.01);
            let fitted = (size * scale).max(egui::vec2(1.0, 1.0));
            let mut clicked = false;
            ui.vertical_centered(|ui| {
                let image = egui::Image::new((texture.id(), fitted))
                    .fit_to_exact_size(fitted)
                    .alt_text(spec.title.clone())
                    .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
                    .sense(egui::Sense::click());
                let response = ui.add(image);
                if response.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
                    clicked = true;
                }
            });
            if clicked {
                *zoom = Some(spec.clone());
            }
        }
        Some(MediaState::Failed(reason)) => {
            ui.colored_label(theme::danger(), (t.rich_image_failed)(&reason));
        }
        None | Some(MediaState::Loading) => {
            ui.label(RichText::new(t.rich_loading_image).color(theme::text_muted()));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_picture_section(
    ui: &mut egui::Ui,
    media: &MediaCache,
    data: &TurnResultData,
    id: Uuid,
    mode: CardMode,
    zoom_request: &mut Option<PictureSpec>,
    point_request: &mut Option<PictureSpec>,
    open_window_request: &mut Option<PictureSpec>,
) -> bool {
    let t = &crate::i18n::t().chat;
    let pair_ba = match mode {
        CardMode::Full => data.shown_before_after(),
        CardMode::PictureOnly => data.before_after.as_ref(),
    };
    if let Some(ba) = pair_ba {
        let state_id = egui::Id::unique(("result_card_before", id));
        let mut show_before = ui.data(|d| d.get_temp::<bool>(state_id)).unwrap_or(false);
        let labels = [t.result_before, t.result_after];
        let selected = if show_before { 0 } else { 1 };
        let pair = Some((ba.before.clone(), ba.after.clone()));
        let before_spec = PictureSpec {
            key: ba.before.clone(),
            title: ba.before_title.clone(),
            source: None,
            before_after: pair.clone(),
        };
        let after_spec = PictureSpec {
            key: ba.after.clone(),
            title: ba.after_title.clone(),
            source: None,
            before_after: pair,
        };
        let current_spec = if show_before {
            &before_spec
        } else {
            &after_spec
        };
        let mut choice = None;
        let row_h = ui.spacing().interact_size.y + 2.0 * ui.spacing().button_padding.y;
        egui::Sides::new().height(row_h).show(
            ui,
            |ui| {
                choice = controls::segmented(ui, &labels, selected);
            },
            |ui| {
                picture_buttons(
                    ui,
                    current_spec,
                    zoom_request,
                    point_request,
                    open_window_request,
                );
            },
        );
        if let Some(choice) = choice {
            show_before = choice == 0;
            ui.data_mut(|d| d.insert_temp(state_id, show_before));
        }
        ui.add_space(4.0);
        let picture = if show_before {
            &before_spec
        } else {
            &after_spec
        };
        draw_picture(ui, media, picture, zoom_request);
        return true;
    }
    let spec = match mode {
        CardMode::Full => data.shown_last_visual().map(|(key, title)| PictureSpec {
            key: key.clone(),
            title: title.to_string(),
            source: None,
            before_after: None,
        }),
        CardMode::PictureOnly => {
            data.last_visual
                .as_ref()
                .map(|(key, title, source)| PictureSpec {
                    key: key.clone(),
                    title: title.clone(),
                    source: source.clone(),
                    before_after: None,
                })
        }
    };
    let Some(spec) = spec else {
        return false;
    };
    draw_picture(ui, media, &spec, zoom_request);
    ui.add_space(4.0);
    egui::Sides::new().show(
        ui,
        |_| {},
        |ui| {
            picture_buttons(ui, &spec, zoom_request, point_request, open_window_request);
        },
    );
    true
}

/// Draws the result card: checks, the turn's picture, and the files it changed with the review
/// icon at the right end of the files row. Picture-only mode keeps only the picture and an
/// optional files row.
pub fn show(ui: &mut egui::Ui, media: &MediaCache, view: CardView<'_>) -> CardOut {
    let mut out = CardOut::default();
    let mut action = None;
    let mut zoom_request: Option<PictureSpec> = None;
    let mut point_request: Option<PictureSpec> = None;
    let mut open_window_request: Option<PictureSpec> = None;
    egui::Frame::new()
        .fill(theme::glass(theme::bg_terminal()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            match view.mode {
                CardMode::PictureOnly => {
                    let shown = show_picture_section(
                        ui,
                        media,
                        view.data,
                        view.id,
                        view.mode,
                        &mut zoom_request,
                        &mut point_request,
                        &mut open_window_request,
                    );
                    if !view.files.is_empty() {
                        if shown {
                            ui.add_space(12.0);
                        }
                        let summary =
                            changes_summary::body(ui, view.id, view.cwd, view.files, view.source);
                        out.file = summary.file;
                    }
                }
                CardMode::Full => {
                    let checks_empty = view.data.checks.is_empty();
                    let checks_out = checks::show_card(
                        ui,
                        checks::CardChecks {
                            rows: &view.data.checks,
                            cut: view.data.checks_cut,
                            off: view.data.checks_off || !view.checks_enabled,
                            checks_enabled: view.checks_enabled,
                            show_switch: view.show_checks_switch,
                            workspace_last_edit: view.workspace_last_edit,
                            app_started_at: view.app_started_at,
                            id: checks::card_state_id(view.id),
                        },
                    );
                    match checks_out {
                        checks::CardChecksOut::RunChecks => {
                            action = Some(ResultCardAction::RunChecks);
                        }
                        checks::CardChecksOut::SetChecksEnabled(on) => {
                            action = Some(ResultCardAction::SetChecksEnabled(on));
                        }
                        checks::CardChecksOut::None | checks::CardChecksOut::ToggleExpanded => {}
                    }
                    if view.data.has_picture() {
                        ui.add_space(if checks_empty { 4.0 } else { 12.0 });
                        show_picture_section(
                            ui,
                            media,
                            view.data,
                            view.id,
                            view.mode,
                            &mut zoom_request,
                            &mut point_request,
                            &mut open_window_request,
                        );
                    }
                    ui.add_space(12.0);
                    let summary = changes_summary::body_with_review(
                        ui,
                        view.id,
                        view.cwd,
                        view.files,
                        view.source,
                        view.review,
                        view.reviewers,
                    );
                    out.file = summary.file;
                    out.review = summary.review;
                    if let Some(message) = summary.scroll_to {
                        action = Some(ResultCardAction::ScrollReview(message));
                    }
                }
            }
        });
    if let Some(spec) = zoom_request {
        media.zoom(Zoom {
            key: spec.key,
            title: spec.title,
            source: spec.source.map(Into::into),
            owner: view.owner,
        });
    }
    if let Some(spec) = point_request {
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
    if let Some(spec) = open_window_request {
        media.open_preview(PreviewContent::Picture {
            owner: view.owner,
            title: spec.title,
            current: spec.key,
            before_after: spec.before_after,
        });
    }
    out.action = action;
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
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
            .find(|row| row.name == "cargo fmt")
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
    fn a_fixed_failure_becomes_out_of_date_but_an_unfixed_one_stays_red() {
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", false),
                ("cargo test", "test result: ok. 10 passed; 0 failed", false),
            ],
            Some("pass | tests | All tests pass | cargo test"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(row_named(&data, "tests").status, CheckStatus::Passed);
        let old = data
            .checks
            .iter()
            .find(|row| row.detail == "cargo test -p a")
            .expect("the omitted earlier failure is still listed");
        assert_eq!(
            old.status,
            CheckStatus::OutOfDate,
            "a later broader pass makes the omitted failure grey"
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
    }

    #[test]
    fn no_report_marks_a_fixed_failure_out_of_date_and_clears_saw_failure() {
        let turn = shell_turn(
            &[
                ("cargo test -p a", "test result: FAILED. 1 failed", false),
                ("cargo test", "test result: ok. 10 passed; 0 failed", false),
            ],
            Some("view"),
        );
        let data = extract(&turn, Path::new("/w"), ProviderId::Claude);
        assert_eq!(data.checks.len(), 2);
        let old = data
            .checks
            .iter()
            .find(|row| row.detail == "cargo test -p a")
            .expect("the earlier failure is listed");
        assert_eq!(old.status, CheckStatus::OutOfDate);
        let broader = data
            .checks
            .iter()
            .find(|row| row.detail == "cargo test")
            .expect("the broader pass is listed");
        assert_eq!(broader.status, CheckStatus::Passed);
        assert!(
            data.checks
                .iter()
                .all(|row| row.status != CheckStatus::Failed),
            "no red row remains: {:?}",
            data.checks
        );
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
        let svg = "```svg\n<svg/>\n```";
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
        assert_eq!(data.suppressed_media_picture_only().len(), 1);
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

    #[test]
    fn row_estimate_uses_the_collapsed_height_and_expands_with_the_file_rows() {
        let base = TurnResultData::default();
        let collapsed_one = row_estimate(&base, 1, false, false, CardMode::Full);
        let collapsed_six = row_estimate(&base, 6, false, false, CardMode::Full);
        assert_eq!(
            collapsed_one, collapsed_six,
            "the file list is collapsed by default"
        );
        let open_one = row_estimate(&base, 1, true, false, CardMode::Full);
        let open_six = row_estimate(&base, 6, true, false, CardMode::Full);
        assert!(open_one > collapsed_one, "{open_one} vs {collapsed_one}");
        assert!(open_six > open_one, "{open_six} vs {open_one}");
        assert!(
            open_six - open_one >= 24.0 * 4.0,
            "five visible rows and show more"
        );
        let mut with_picture = base.clone();
        with_picture.before_after = Some(BeforeAfter {
            before: MediaKey::Url("https://example.invalid/before.png".into()),
            after: MediaKey::Url("https://example.invalid/after.png".into()),
            before_title: "Before".into(),
            after_title: "After".into(),
        });
        assert!(
            row_estimate(&with_picture, 1, false, false, CardMode::Full) > collapsed_one + 240.0
        );

        let with_rows = |n: usize| {
            let mut data = base.clone();
            data.checks = (0..n)
                .map(|_| checks_row(CheckStatus::Passed, None))
                .collect();
            row_estimate(&data, 1, false, false, CardMode::Full)
        };
        let with_rows_open = |n: usize| {
            let mut data = base.clone();
            data.checks = (0..n)
                .map(|_| checks_row(CheckStatus::Passed, None))
                .collect();
            row_estimate(&data, 1, false, true, CardMode::Full)
        };
        assert!(
            with_rows_open(1) > with_rows(1),
            "expanded checks are taller"
        );
        assert!(
            with_rows_open(5) > with_rows_open(2),
            "each expanded check row adds height"
        );
        let picture_data = base.clone();
        let picture_only = row_estimate(&picture_data, 0, false, false, CardMode::PictureOnly);
        assert!(picture_only > 240.0);
        assert!(picture_only < row_estimate(&with_picture, 2, true, true, CardMode::Full));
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
        assert_eq!(
            data.suppressed_media(),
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
        assert!(data.suppressed_media().is_empty());
        assert!(matches!(
            data.last_visual,
            Some((MediaKey::Svg(_), _, Some(_)))
        ));
    }
}
