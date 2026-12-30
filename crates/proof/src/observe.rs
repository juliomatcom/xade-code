//! Observing shell commands in a turn.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use xade_core::{LocalCheckRun, Message, ProviderId, Role, TaskEnd, TurnCheckRun};

use crate::detect::{
    classify_check, classify_check_structured, detect_command, ends_in_its_only_check,
    has_error_line, has_success_marker, has_uppercase_failed, nonzero_failed, ran_zero_tests,
    segment_detect, unmasked, CheckKind, CheckOutcome,
};
use crate::dir::{self, CheckDir, CheckState, Scope, SegmentDepth, ToolResultInfo};
use crate::resolve::is_neutral_step;
use crate::shell::{
    call_command, check_command, command_tokens, is_command_segment, is_shell_tool,
    matching_tokens, normalize_command, program_name, shell_words, split_segments, unwrap_shell,
};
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
                let subagent_payload = serde_json::json!({"command": run.command}).to_string();
                let command = unwrap_shell(&run.command).into_owned();
                let mut obs = observe_command(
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
                );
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
        let mut obs = observe_command(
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
        );
        finish_observed(&mut obs, scope, start_dir);
        state.note_used(&obs.dir, scope);
        observed.push(obs);
    }
    observed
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
    let command = unwrap_shell(command);
    let text = command.as_ref();
    if split_segments(text).len() != 1 || !unmasked(text) {
        return false;
    }
    let tokens = matching_tokens(text);
    tokens
        .first()
        .is_some_and(|word| program_name(word).eq_ignore_ascii_case("xade"))
        && tokens.get(1).is_some_and(|word| word == "check")
}

fn observe_local_run(run: &LocalCheckRun, scope: &Scope) -> ObservedCheck {
    observe_stored_run(
        &run.command,
        &run.output,
        run.exit_code,
        run.started_at,
        run.ended_at,
        run.tree_print.as_deref(),
        run.output_cut,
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
        run.output_cut,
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
    output_cut: bool,
    branch: Option<&str>,
    call_id: String,
    scope: &Scope,
) -> ObservedCheck {
    let tree = tree_print.and_then(TreePrint::parse);
    let unwrapped = unwrap_shell(command).into_owned();
    if is_plain_xade_check(&unwrapped) {
        let outcome = xade_check_outcome(output, false).unwrap_or(CheckOutcome::Ran);
        let mut obs = observe_xade_check(unwrapped, outcome, started_at, ended_at, &call_id, None);
        finish_observed(&mut obs, scope, scope.session_dir());
        obs.tree = tree;
        obs.branch = branch.map(str::to_string);
        return obs;
    }
    let payload = serde_json::json!({"command": command}).to_string();
    let structured = exit_code
        .map(|code| serde_json::json!({ xade_core::SHELL_EXIT_CODE_KEY: code }).to_string());
    // A local run has no provider: OpenCode's rule trusts only an explicit exit code 0, and
    // `unmasked` still gates that trust, so a masked pipe never passes by exit code alone.
    let mut obs = observe_command(
        ProviderId::OpenCode,
        "Bash",
        &payload,
        unwrapped,
        false,
        output,
        exit_code.is_none(),
        structured.as_deref(),
        started_at,
        Some(ended_at),
        &call_id,
        false,
        output_cut,
        Some(call_id.clone()),
    );
    finish_observed(&mut obs, scope, scope.session_dir());
    obs.tree = tree;
    obs.branch = branch.map(str::to_string);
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
    let tokens = command_tokens(&command);
    let segment = matching_tokens(&command);
    let mut segments = Vec::new();
    let mut segment_outcomes = Vec::new();
    let mut segment_exact = Vec::new();
    if !segment.is_empty() {
        segments.push(segment);
        segment_outcomes.push(outcome);
        segment_exact.push(true);
    }
    let tree = xade_core::tree_print(structured_json).and_then(|text| TreePrint::parse(&text));
    let branch = xade_core::check_branch(structured_json);
    ObservedCheck {
        normalized_cmd: normalize_command(&command),
        tokens,
        segments: segments.clone(),
        segment_depths: vec![SegmentDepth::default(); segments.len()],
        segment_outcomes,
        segment_exact,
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn observe_command(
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
    let mut segment_depths = Vec::new();
    let mut segment_outcomes = Vec::new();
    let mut segment_exact = Vec::new();
    let mut outcome = outcome;
    if cut && !trusted && outcome == CheckOutcome::Passed {
        outcome = CheckOutcome::Ran;
    }
    let whole = outcome;
    let mut zero_tests = false;
    let mut depth = 0i32;
    for (i, &raw) in raw_segments.iter().enumerate() {
        let seg_depth = dir::scan_segment_depth(raw, &mut depth);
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
        segment_depths.push(seg_depth);
        segment_outcomes.push(segment_outcome);
    }
    if zero_tests && outcome == CheckOutcome::Passed {
        outcome = CheckOutcome::Ran;
    }
    let tree = (!background && !background_result && output_call.is_some())
        .then(|| xade_core::tree_print(structured_json))
        .flatten()
        .and_then(|text| TreePrint::parse(&text));
    let branch = xade_core::check_branch(structured_json);
    ObservedCheck {
        normalized_cmd: normalize_command(&command),
        tokens,
        segments,
        segment_depths,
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
        tree,
        branch,
        start_dir: CheckDir::Unknown,
        dir: CheckDir::Unknown,
        foreign: false,
    }
}

pub(crate) fn shows_failure(output: &str) -> bool {
    has_uppercase_failed(output) || has_error_line(output) || nonzero_failed(output)
}

/// The exit code the command itself printed for segment `i`: an `echo` with `$?` right after it
/// (`./check.sh; echo "exit $?"`) and exactly one output line saying it. After a pipe `$?`
/// belongs to the last command, so a piped segment has none.
pub(crate) fn printed_exit(
    command: &str,
    segments: &[&str],
    i: usize,
    output: &str,
) -> Option<i64> {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn observe_outcome(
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
pub(crate) fn exit_verdict(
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
pub(crate) fn trusted_exit(provider: ProviderId, structured_json: Option<&str>) -> bool {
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
pub(crate) fn structured_exit_code(structured_json: Option<&str>) -> Option<i64> {
    let value: serde_json::Value = serde_json::from_str(structured_json?).ok()?;
    let code = value.get(xade_core::SHELL_EXIT_CODE_KEY)?;
    code.as_i64()
        .or_else(|| code.as_str().and_then(|s| s.trim().parse().ok()))
}
