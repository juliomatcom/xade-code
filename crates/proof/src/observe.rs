//! Observing shell commands in a turn.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use xade_core::{
    LocalCheckRun, Message, ProviderId, Role, TaskEnd, TurnCheckRun, SHELL_RUN_SCHEMA_VERSION,
};

use crate::detect::{detect_command, ran_zero_tests, segment_check, CheckKind, CheckOutcome};
use crate::dir::{self, CheckDir, CheckState, Scope, SegmentDepth, ToolResultInfo};
use crate::parser;
use crate::shell::{call_command, check_command, is_command_tokens, is_shell_tool, program_name};
use crate::tree_print::TreePrint;

/// One shell call Xade observed in a turn, regardless of whether it looks like a build or test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ObservedCheck {
    /// The command as the tool received it, trimmed.
    pub command: String,
    /// The command tokens without redirections, joined by spaces.
    pub normalized_cmd: String,
    /// Shell-like tokens without redirections, for compound detection.
    pub tokens: Vec<String>,
    /// The command's shell segments, each without redirections/environment prefixes.
    pub segments: Vec<Vec<String>>,
    /// Parenthesis nesting of each segment, aligned with `segments`.
    pub segment_depths: Vec<SegmentDepth>,
    /// The outcome of each shell segment, aligned with `segments`.
    pub segment_outcomes: Vec<CheckOutcome>,
    /// Whether that outcome is the segment's own printed exit code, aligned with `segments`.
    pub segment_exact: Vec<bool>,
    /// Per-segment folders reported by the shell recorder, aligned with `segments` when known.
    pub segment_dirs: Option<Vec<CheckDir>>,
    /// Whether each test segment ran zero tests, aligned with `segments`.
    pub segment_zero_tests: Vec<bool>,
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
    /// The stored working-tree print of the run, when one was saved for it.
    pub tree: Option<TreePrint>,
    /// The git branch of `dir` when it was stored with the run.
    pub branch: Option<String>,
    /// The folder the shell started in before any explicit `cd`.
    pub start_dir: CheckDir,
    /// The folder the check ran in, after any explicit `cd` before it.
    pub dir: CheckDir,
    /// Whether `dir` is outside the session folder, a nested worktree, or unknown.
    pub foreign: bool,
}

fn finish_observed(obs: &mut ObservedCheck, scope: &Scope, start_dir: CheckDir) {
    let check_dir =
        dir::dir_for_observed_segments(scope, &start_dir, &obs.segments, &obs.segment_depths);
    obs.foreign = scope.is_foreign(&check_dir);
    obs.dir = check_dir;
    obs.start_dir = start_dir;
}

fn segment_parts(parsed: &parser::ParsedCommand) -> (Vec<Vec<String>>, Vec<SegmentDepth>) {
    parsed
        .segments
        .iter()
        .filter(|segment| !segment.tokens.is_empty() && is_command_tokens(&segment.tokens))
        .map(|segment| {
            (
                segment.tokens.clone(),
                SegmentDepth {
                    start: segment.depth,
                    exec: segment.depth,
                    end: segment.depth,
                },
            )
        })
        .unzip()
}

/// Every shell tool call in the turn, including shell runs saved from subagent calls.
/// Ordinary commands stay for matching reported checks; recognition (`kind`) marks the commands
/// that can stand in for checks on their own.
pub(crate) fn observed_shell_checks(
    turn: &[Message],
    provider: ProviderId,
    running: &HashSet<String>,
    state: &mut CheckState,
    scope: &Scope,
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
        #[cfg(test)]
        crate::count_visit();
        // A session that changed provider keeps the calls of the one before.
        let provider = call.provider_id.unwrap_or(provider);
        let started_at = match ran_after {
            Some(at) if provider == ProviderId::Claude => call.created_at.max(at),
            _ => call.created_at,
        };
        if let Some(done) = call.tool_use_id.as_deref().and_then(|id| results.get(id)) {
            ran_after = Some(ran_after.map_or(done.created_at, |at| at.max(done.created_at)));
        }
        let carried = (provider == ProviderId::Claude).then(|| state.carried_dir(scope));
        if provider == ProviderId::Claude {
            let payload = call.tool_payload_json.as_deref();
            let result = call
                .tool_use_id
                .as_deref()
                .and_then(|id| results.get(id).copied())
                .map(|result| ToolResultInfo {
                    output: &result.content_text,
                    is_error: result.is_error,
                    structured_json: result.tool_payload_json.as_deref(),
                });
            state.apply_claude_call(
                call.tool_name.as_deref().unwrap_or_default(),
                payload,
                result,
                scope,
            );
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
        if !is_shell_tool(tool) {
            if let Some(command) = check_command(tool, payload) {
                if let Some(outcome) = xade_check_outcome(&result.content_text, result.is_error) {
                    let mut obs = observe_xade_check(
                        command,
                        outcome,
                        started_at,
                        result.created_at,
                        id,
                        result.tool_payload_json.as_deref(),
                    );
                    // `xade_check` always runs in the session folder its server started in.
                    obs.start_dir = scope.session_dir();
                    obs.dir = scope.session_dir();
                    obs.foreign = false;
                    observed.push(obs);
                }
                continue;
            }
            for run in xade_core::subagent_shell(result.tool_payload_json.as_deref()) {
                #[cfg(test)]
                crate::count_visit();
                let started_at = OffsetDateTime::from_unix_timestamp_nanos(
                    i128::from(run.started_at) * 1_000_000,
                )
                .unwrap_or(OffsetDateTime::UNIX_EPOCH);
                let command = parser::unwrap_shell(&run.command).into_owned();
                if let Some(stored) = run.shell_run.as_ref() {
                    let start = if provider == ProviderId::Claude {
                        carried.clone().unwrap_or_else(|| scope.session_dir())
                    } else {
                        scope.session_dir()
                    };
                    let context = crate::v2::V2Context {
                        command: &command,
                        output: &run.output,
                        started_at,
                        ended_at: None,
                        call_id: None,
                        background_call: None,
                        tree: None,
                        branch: None,
                        default_dir: Some(start),
                        scope,
                    };
                    for obs in crate::v2::observe_run(stored, &context) {
                        state.note_used(&obs.dir, scope);
                        observed.push(obs);
                    }
                    continue;
                }
                let mut obs =
                    observe_unwired(command, false, None, false, started_at, None, id, None);
                let exit = if run.is_error {
                    Some(1)
                } else {
                    matches!(provider, ProviderId::Claude | ProviderId::Codex).then_some(0)
                };
                if let Some(exit) = exit {
                    apply_exit_outcome(&mut obs, exit, &run.output, run.is_error);
                }
                let start = if provider == ProviderId::Claude {
                    carried.clone().unwrap_or_else(|| scope.session_dir())
                } else {
                    scope.session_dir()
                };
                finish_observed(&mut obs, scope, start);
                state.note_used(&obs.dir, scope);
                observed.push(obs);
            }
            continue;
        }
        let Some((command, background)) = call_command(tool, payload) else {
            continue;
        };
        let start_dir = if let Some(raw) = dir::payload_dir(payload) {
            let dir = scope.resolve(&scope.session_dir(), &raw);
            state.note_used(&dir, scope);
            dir
        } else if let Some(carried) = carried {
            carried
        } else {
            scope.session_dir()
        };
        let background_result =
            xade_core::is_background_result(result.tool_payload_json.as_deref());
        let ended_at = if background || background_result {
            None
        } else {
            Some(result.created_at)
        };
        let output_call = (!background && !background_result).then(|| id.to_string());
        if let Some(run) = crate::v2::stored_run(result.tool_payload_json.as_deref()) {
            let tree = (!background && !background_result && output_call.is_some())
                .then(|| xade_core::tree_print(result.tool_payload_json.as_deref()))
                .flatten()
                .and_then(|text| TreePrint::parse(&text));
            let branch = xade_core::check_branch(result.tool_payload_json.as_deref());
            let context = crate::v2::V2Context {
                command: &command,
                output: &result.content_text,
                started_at,
                ended_at,
                call_id: output_call,
                background_call: background_result.then(|| id.to_string()),
                tree,
                branch,
                default_dir: Some(start_dir.clone()),
                scope,
            };
            for obs in crate::v2::observe_run(&run, &context) {
                state.note_used(&obs.dir, scope);
                observed.push(obs);
            }
            continue;
        }
        let exit = foreground_exit(provider, result);
        let mut obs = observe_unwired(
            command,
            background,
            result.tool_payload_json.as_deref(),
            running.contains(id),
            started_at,
            ended_at,
            id,
            output_call,
        );
        if !background && !background_result {
            if let Some(exit) = exit {
                apply_exit_outcome(&mut obs, exit, &result.content_text, result.is_error);
            }
        }
        finish_observed(&mut obs, scope, start_dir);
        state.note_used(&obs.dir, scope);
        observed.push(obs);
    }
    observed
}

fn apply_exit_outcome(obs: &mut ObservedCheck, exit: i32, output: &str, is_error: bool) {
    let parsed = parser::parse_command_or_fallback(&obs.command);
    let (outcome, single, _chain) = crate::v2::host_outcome(&parsed, exit);
    let mut outcome = outcome;
    if is_error && exit != 0 && outcome == CheckOutcome::Ran && parsed.is_and_only_chain() {
        outcome = CheckOutcome::Failed;
    }
    let piped = parsed.flags.has_pipe;
    let test_runners: Vec<_> = parsed
        .segments
        .iter()
        .filter_map(|segment| match segment_check(&segment.tokens) {
            Some((CheckKind::Tests, runner)) => Some(runner),
            _ => None,
        })
        .collect();
    let zero_tests =
        exit == 0 && test_runners.len() == 1 && !piped && ran_zero_tests(test_runners[0], output);
    let base_outcome = if zero_tests && outcome == CheckOutcome::Passed {
        CheckOutcome::Ran
    } else {
        outcome
    };
    obs.outcome = base_outcome;
    obs.segment_zero_tests = obs
        .segments
        .iter()
        .map(|segment| zero_tests && matches!(segment_check(segment), Some((CheckKind::Tests, _))))
        .collect();
    obs.segment_outcomes = obs
        .segments
        .iter()
        .enumerate()
        .map(|(index, _)| {
            if obs.segment_zero_tests.get(index).copied().unwrap_or(false) {
                CheckOutcome::Ran
            } else {
                outcome
            }
        })
        .collect();
    obs.segment_exact = vec![single; obs.segments.len()];
    obs.zero_tests = zero_tests;
}

fn foreground_exit(provider: ProviderId, result: &Message) -> Option<i32> {
    let code = result
        .tool_payload_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|value| {
            let code = value.get(xade_core::SHELL_EXIT_CODE_KEY)?;
            code.as_i64()
                .or_else(|| code.as_str().and_then(|text| text.trim().parse().ok()))
        });
    match code {
        Some(code) => Some(i32::try_from(code).unwrap_or(1)),
        None if result.is_error => Some(1),
        None => matches!(provider, ProviderId::Claude | ProviderId::Codex).then_some(0),
    }
}

/// Whether a local run finished without proving a clear pass or fail for its command.
pub(crate) fn local_run_inconclusive(run: &LocalCheckRun) -> bool {
    let scope = Scope::new(Path::new(""), None);
    let obs = observe_local_run(run, &scope);
    obs.zero_tests || obs.outcome == CheckOutcome::Ran
}

/// Local check reruns started after the turn ended, as observations beside the later turns'.
pub(crate) fn observed_local_checks(
    runs: &[LocalCheckRun],
    turn_ended_at: Option<OffsetDateTime>,
    state: &mut CheckState,
    scope: &Scope,
) -> Vec<ObservedCheck> {
    runs.iter()
        .filter(|run| turn_ended_at.is_none_or(|end| run.started_at > end))
        .map(|run| {
            let obs = observe_local_run(run, scope);
            state.note_used(&obs.dir, scope);
            obs
        })
        .collect()
}

fn is_plain_xade_check(command: &str) -> bool {
    let Ok(parsed) = parser::parse_command(command) else {
        return false;
    };
    if !parsed.is_single_simple() {
        return false;
    }
    let Some(segment) = parsed.segments.first() else {
        return false;
    };
    segment
        .tokens
        .first()
        .is_some_and(|word| program_name(word).eq_ignore_ascii_case("xade"))
        && segment.tokens.get(1).is_some_and(|word| word == "check")
}

fn observe_local_run(run: &LocalCheckRun, scope: &Scope) -> ObservedCheck {
    observe_stored_run(
        &run.command,
        &run.output,
        run.exit_code,
        run.started_at,
        run.ended_at,
        run.tree_print.as_deref(),
        run.branch.as_deref(),
        format!("local:{}", run.id),
        scope,
    )
}

pub(crate) fn observe_turn_check(run: &TurnCheckRun, scope: &Scope) -> ObservedCheck {
    observe_stored_run(
        &run.command,
        &run.output,
        run.exit_code,
        run.started_at,
        run.ended_at,
        run.tree_print.as_deref(),
        run.branch.as_deref(),
        format!("local:{}", run.id),
        scope,
    )
}

#[allow(clippy::too_many_arguments)]
fn observe_stored_run(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    started_at: OffsetDateTime,
    ended_at: OffsetDateTime,
    tree_print: Option<&str>,
    branch: Option<&str>,
    call_id: String,
    scope: &Scope,
) -> ObservedCheck {
    let tree = tree_print.and_then(TreePrint::parse);
    let unwrapped = parser::unwrap_shell(command).into_owned();
    if is_plain_xade_check(&unwrapped) {
        let outcome = xade_check_outcome(output, false).unwrap_or(CheckOutcome::Ran);
        let mut obs = observe_xade_check(unwrapped, outcome, started_at, ended_at, &call_id, None);
        finish_observed(&mut obs, scope, scope.session_dir());
        obs.tree = tree;
        obs.branch = branch.map(str::to_string);
        return obs;
    }
    let run = xade_core::ShellRun {
        v: SHELL_RUN_SCHEMA_VERSION,
        engine: xade_core::ShellEngine::Host,
        cwd: scope.session_path().to_string_lossy().into_owned(),
        start: (started_at.unix_timestamp_nanos() / 1_000_000) as i64,
        end: (ended_at.unix_timestamp_nanos() / 1_000_000) as i64,
        exit: exit_code.unwrap_or(1),
        pipes: Vec::new(),
    };
    let context = crate::v2::V2Context {
        command: &unwrapped,
        output,
        started_at,
        ended_at: Some(ended_at),
        call_id: Some(call_id),
        background_call: None,
        tree,
        branch: branch.map(str::to_string),
        default_dir: Some(scope.session_dir()),
        scope,
    };
    let Some(mut obs) = crate::v2::observe_run(&run, &context).pop() else {
        unreachable!("a host run observes one command");
    };
    if exit_code.is_none() {
        obs.outcome = CheckOutcome::Failed;
        obs.segment_outcomes = vec![CheckOutcome::Failed; obs.segments.len()];
    }
    obs
}

/// Paths a `xade check` segment names, skipping `--` and options; `None` when the segment is not
/// a plain `xade check` command.
fn xade_check_segment_paths(segment: &[String]) -> Option<Vec<String>> {
    let first = segment.first()?;
    if !program_name(first).eq_ignore_ascii_case("xade")
        || segment.get(1).map(String::as_str) != Some("check")
    {
        return None;
    }
    let mut options_done = false;
    let mut paths = Vec::new();
    for token in &segment[2..] {
        if !options_done {
            if token == "--" {
                options_done = true;
                continue;
            }
            if token == "-h" || token == "--help" {
                return None;
            }
            if token != "-" && token.starts_with('-') {
                return None;
            }
        }
        paths.push(token.clone());
    }
    (!paths.is_empty()).then_some(paths)
}

/// Changed-file paths that a turn already freshly checked with `xade_check` or a plain `xade
/// check ...` shell run in the session folder, with the latest run's start time.
pub fn checked_xade_paths(
    turn: &[Message],
    provider: ProviderId,
    session_cwd: &Path,
    state: &mut CheckState,
) -> Vec<(PathBuf, OffsetDateTime)> {
    let home = xade_core::proc::home_dir();
    let scope = Scope::new(session_cwd, home.as_deref());
    let observed = observed_shell_checks(turn, provider, &HashSet::new(), state, &scope);
    let mut mcp_paths: HashMap<&str, Vec<String>> = HashMap::new();
    for call in turn.iter().filter(|m| m.role == Role::ToolCall) {
        let (Some(tool), Some(id)) = (call.tool_name.as_deref(), call.tool_use_id.as_deref())
        else {
            continue;
        };
        if !xade_core::is_check_tool(tool) {
            continue;
        }
        let Some(payload) = call.tool_payload_json.as_deref() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            continue;
        };
        let Some(paths) = value.get("paths").and_then(serde_json::Value::as_array) else {
            continue;
        };
        let paths = paths
            .iter()
            .filter_map(|path| path.as_str().map(str::to_string))
            .collect();
        mcp_paths.insert(id, paths);
    }
    let mut latest: HashMap<PathBuf, OffsetDateTime> = HashMap::new();
    let mut record = |raw: &str, started_at: OffsetDateTime| {
        let CheckDir::Known(path) = scope.resolve(&scope.session_dir(), raw) else {
            return;
        };
        let entry = latest.entry(path).or_insert(started_at);
        if started_at > *entry {
            *entry = started_at;
        }
    };
    for obs in &observed {
        if !scope.is_root_check(&obs.dir) {
            continue;
        }
        if let Some(call_id) = obs.call_id.as_deref() {
            if let Some(paths) = mcp_paths.get(call_id) {
                if matches!(obs.outcome, CheckOutcome::Passed | CheckOutcome::Failed) {
                    for raw in paths {
                        record(raw, obs.started_at);
                    }
                }
                continue;
            }
        }
        for (i, segment) in obs.segments.iter().enumerate() {
            let Some(outcome) = obs.segment_outcomes.get(i) else {
                continue;
            };
            if !matches!(outcome, CheckOutcome::Passed | CheckOutcome::Failed) {
                continue;
            }
            let Some(paths) = xade_check_segment_paths(segment) else {
                continue;
            };
            for raw in paths {
                record(&raw, obs.started_at);
            }
        }
    }
    let mut out: Vec<(PathBuf, OffsetDateTime)> = latest.into_iter().collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The checked result of a `xade_check` MCP call, decided by its last non-empty sentinel line.
/// Anything else (operational errors, declined calls, a missing sentinel) records no observation.
fn xade_check_outcome(result_text: &str, is_error: bool) -> Option<CheckOutcome> {
    if is_error {
        return None;
    }
    let last = result_text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let rest = last.strip_prefix("xade-check: ")?;
    if let Some(files) = rest.strip_prefix("ok files=") {
        if !files.is_empty()
            && files.bytes().all(|b| b.is_ascii_digit())
            && files.parse::<usize>().ok().is_some_and(|files| files >= 1)
        {
            return Some(CheckOutcome::Passed);
        }
        return None;
    }
    if let Some(after) = rest.strip_prefix("failed") {
        if after.is_empty() || after.starts_with(char::is_whitespace) {
            return Some(CheckOutcome::Failed);
        }
    }
    None
}

fn observe_xade_check(
    command: String,
    outcome: CheckOutcome,
    started_at: OffsetDateTime,
    ended_at: OffsetDateTime,
    call_id: &str,
    structured_json: Option<&str>,
) -> ObservedCheck {
    let tokens = parser::matching_tokens(&command);
    let mut segments = Vec::new();
    let mut segment_outcomes = Vec::new();
    let mut segment_exact = Vec::new();
    if !tokens.is_empty() {
        segments.push(tokens.clone());
        segment_outcomes.push(outcome);
        segment_exact.push(true);
    }
    let tree = xade_core::tree_print(structured_json).and_then(|text| TreePrint::parse(&text));
    let branch = xade_core::check_branch(structured_json);
    ObservedCheck {
        normalized_cmd: parser::normalize_command(&command),
        tokens,
        segments: segments.clone(),
        segment_depths: vec![SegmentDepth::default(); segments.len()],
        segment_outcomes,
        segment_exact,
        segment_dirs: None,
        segment_zero_tests: vec![false; segments.len()],
        kind: Some(CheckKind::Build),
        compound: false,
        command,
        outcome,
        zero_tests: false,
        started_at,
        ended_at: Some(ended_at),
        background_call: None,
        call_id: Some(call_id.to_string()),
        tree,
        branch,
        start_dir: CheckDir::Unknown,
        dir: CheckDir::Unknown,
        foreign: false,
    }
}

pub(crate) fn hides_exit(tokens: &[String]) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    let program = program_name(first);
    if program == "!"
        || ["eval", "ssh", "cmd", "powershell", "pwsh"]
            .iter()
            .any(|name| program.eq_ignore_ascii_case(name))
    {
        return true;
    }
    ["bash", "sh", "zsh", "dash", "fish"]
        .iter()
        .any(|shell| program.eq_ignore_ascii_case(shell))
        && tokens[1..].iter().any(|later| {
            later.starts_with('-')
                && !later.starts_with("--")
                && later.len() > 1
                && later[1..].contains('c')
        })
}

fn unmasked_or_ends_in_check(parsed: &parser::ParsedCommand) -> bool {
    if parsed.is_unmasked()
        && parsed
            .segments
            .iter()
            .all(|segment| !hides_exit(&segment.tokens))
    {
        return true;
    }
    if parsed.flags.has_pipe || parsed.flags.has_or || parsed.flags.has_background {
        return false;
    }
    let Some((last, earlier)) = parsed.segments.split_last() else {
        return false;
    };
    segment_check(&last.tokens).is_some()
        && earlier
            .iter()
            .all(|segment| segment_check(&segment.tokens).is_none())
}

/// The outcome of a background task from its explicit task lifecycle; an unverified foreground
/// shell call only ever ran.
fn unwired_outcome(
    command: &str,
    background: bool,
    structured_json: Option<&str>,
    running: bool,
) -> CheckOutcome {
    if !xade_core::is_background_result(structured_json) || background {
        return CheckOutcome::Ran;
    }
    match xade_core::background_end(structured_json) {
        Some(TaskEnd::Completed) => {
            let parsed = parser::parse_command_or_fallback(command);
            if unmasked_or_ends_in_check(&parsed) {
                CheckOutcome::Passed
            } else {
                CheckOutcome::Ran
            }
        }
        Some(TaskEnd::Failed) => CheckOutcome::Failed,
        Some(TaskEnd::Stopped) => CheckOutcome::Stopped,
        None if running => CheckOutcome::Running,
        None => CheckOutcome::Stopped,
    }
}

#[allow(clippy::too_many_arguments)]
fn observe_unwired(
    command: String,
    background: bool,
    structured_json: Option<&str>,
    running: bool,
    started_at: OffsetDateTime,
    ended_at: Option<OffsetDateTime>,
    call_id: &str,
    output_call: Option<String>,
) -> ObservedCheck {
    let parsed = parser::parse_command_or_fallback(&command);
    let (segments, segment_depths) = segment_parts(&parsed);
    let kind = detect_command(&command).map(|(kind, _)| kind);
    let compound = segments.len() > 1 || parsed.flags.has_control_flow;
    let outcome = unwired_outcome(&command, background, structured_json, running);
    let background_result = xade_core::is_background_result(structured_json);
    let exact = matches!(outcome, CheckOutcome::Passed | CheckOutcome::Failed);
    let segment_count = segments.len();
    let tree = (!background && !background_result && output_call.is_some())
        .then(|| xade_core::tree_print(structured_json))
        .flatten()
        .and_then(|text| TreePrint::parse(&text));
    ObservedCheck {
        normalized_cmd: parser::normalize_command(&command),
        tokens: parser::matching_tokens(&command),
        segment_outcomes: vec![outcome; segment_count],
        segment_exact: vec![exact; segment_count],
        segments,
        segment_depths,
        segment_dirs: None,
        segment_zero_tests: vec![false; segment_count],
        kind,
        compound,
        command,
        outcome,
        zero_tests: false,
        started_at,
        ended_at,
        background_call: background_result.then(|| call_id.to_string()),
        call_id: output_call,
        tree,
        branch: xade_core::check_branch(structured_json),
        start_dir: CheckDir::Unknown,
        dir: CheckDir::Unknown,
        foreign: false,
    }
}
