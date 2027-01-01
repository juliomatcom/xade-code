//! Reader for persisted v2 `xadeShellRun` records.

use time::OffsetDateTime;
use xade_core::{ShellEngine, ShellRun, ShellStage, ShellStageWire, SHELL_RUN_SCHEMA_VERSION};

use crate::detect::{detect_command, ran_zero_tests, segment_check, CheckKind, CheckOutcome};
use crate::dir::{self, CheckDir, Scope, SegmentDepth};
use crate::observe::ObservedCheck;
use crate::parser;
use crate::resolve::identity_tokens;
use crate::shell::{is_command_tokens, program_name};
use crate::tree_print::TreePrint;

/// Wire-time helper: whether a stage ran zero tests. Cut stages skip the check, and the final
/// stage (no captured `out`) uses the tool result output when it is the only unpiped test.
pub fn stage_ran_zero_tests(
    stage: &ShellStageWire,
    tool_result_output: Option<&str>,
    is_only_unpiped_test: bool,
) -> bool {
    if stage.cut {
        return false;
    }
    if let Some(text) = stage.out.as_deref() {
        return stage_zero_tests(&stage.cmd, text);
    }
    if is_only_unpiped_test {
        if let Some(output) = tool_result_output {
            return stage_zero_tests(&stage.cmd, output);
        }
    }
    false
}

fn stage_zero_tests(command: &str, output: &str) -> bool {
    detect_command(command)
        .is_some_and(|(kind, runner)| kind == CheckKind::Tests && ran_zero_tests(runner, output))
}

/// Parses a tool result payload's `xadeShellRun` when it stores a schema-v2 run.
pub(crate) fn stored_run(structured_json: Option<&str>) -> Option<ShellRun> {
    let value: serde_json::Value = serde_json::from_str(structured_json?).ok()?;
    let run_value = value.get("xadeShellRun")?;
    let run: ShellRun = if let Some(text) = run_value.as_str() {
        serde_json::from_str(text).ok()?
    } else {
        serde_json::from_value(run_value.clone()).ok()?
    };
    (run.v == SHELL_RUN_SCHEMA_VERSION).then_some(run)
}

pub(crate) struct V2Context<'a> {
    pub command: &'a str,
    pub output: &'a str,
    pub started_at: OffsetDateTime,
    pub ended_at: Option<OffsetDateTime>,
    pub call_id: Option<String>,
    pub background_call: Option<String>,
    pub tree: Option<TreePrint>,
    pub branch: Option<String>,
    pub default_dir: Option<CheckDir>,
    pub scope: &'a Scope,
}

/// Observes a schema-v2 stored run, returning one observation per tool call.
pub(crate) fn observe_run(run: &ShellRun, context: &V2Context<'_>) -> Vec<ObservedCheck> {
    match run.engine {
        ShellEngine::Brush | ShellEngine::Mvdan => observe_native(run, context),
        ShellEngine::Host => vec![observe_host(run, context)],
    }
}

fn resolved_cwd(scope: &Scope, default_dir: Option<&CheckDir>, cwd: &str) -> CheckDir {
    if cwd.is_empty() {
        default_dir.cloned().unwrap_or_else(|| scope.session_dir())
    } else {
        scope.resolve(&scope.session_dir(), cwd)
    }
}

fn native_start_dir(run: &ShellRun, context: &V2Context<'_>) -> CheckDir {
    let cwd = run
        .pipes
        .first()
        .map(|pipe| pipe.cwd.as_str())
        .unwrap_or(run.cwd.as_str());
    resolved_cwd(context.scope, context.default_dir.as_ref(), cwd)
}

pub(crate) fn host_outcome(
    parsed: &parser::ParsedCommand,
    exit: i32,
) -> (CheckOutcome, bool, bool) {
    let single = parsed.is_single_simple() && parsed.segments.len() == 1;
    let and_only_chain = parsed.is_and_only_chain();
    let outcome = if exit == 0 {
        if single || and_only_chain {
            CheckOutcome::Passed
        } else {
            CheckOutcome::Ran
        }
    } else if single {
        CheckOutcome::Failed
    } else {
        CheckOutcome::Ran
    };
    (outcome, single, and_only_chain)
}

/// Returns the inner script of a shell wrapper with a `-c`-style flag, even when the inner
/// text has `$` or backticks.
fn parse_wrapper_inner(command: &str) -> Option<String> {
    let parsed = parser::parse_command(command).ok()?;
    if parsed.segments.len() != 1 {
        return None;
    }
    let words = &parsed.segments[0].tokens;
    let program = program_name(words.first()?);
    if !["bash", "sh", "zsh", "dash"]
        .iter()
        .any(|shell| program.eq_ignore_ascii_case(shell))
    {
        return None;
    }
    let rest = &words[1..];
    let mut index = 0usize;
    while index < rest.len() {
        let word = rest[index].as_str();
        if word.starts_with("--") {
            index += 1;
            continue;
        }
        if !word.starts_with('-') || word.len() == 1 {
            return None;
        }
        if matches!(word, "-o" | "+o" | "-O" | "+O") {
            index += 2;
            continue;
        }
        if word[1..].contains('c') {
            return rest.get(index + 1).cloned();
        }
        index += 1;
    }
    None
}

fn filtered_parsed_segments(
    parsed: &parser::ParsedCommand,
) -> (Vec<Vec<String>>, Vec<SegmentDepth>) {
    let mut segments = Vec::new();
    let mut depths = Vec::new();
    for segment in &parsed.segments {
        if segment.tokens.is_empty() || !is_command_tokens(&segment.tokens) {
            continue;
        }
        segments.push(segment.tokens.clone());
        depths.push(SegmentDepth {
            start: segment.depth,
            exec: segment.depth,
            end: segment.depth,
        });
    }
    (segments, depths)
}

fn apply_intra_command_retries(
    outcomes: &mut [CheckOutcome],
    segments: &[Vec<String>],
    dirs: &[CheckDir],
) {
    let len = outcomes.len();
    for index in 0..len {
        if outcomes[index] != CheckOutcome::Failed || segment_check(&segments[index]).is_none() {
            continue;
        }
        let identity = identity_tokens(&segments[index]);
        let dir = &dirs[index];
        let superseded = (index + 1..len).any(|later| {
            outcomes[later] == CheckOutcome::Passed
                && segment_check(&segments[later]).is_some()
                && &dirs[later] == dir
                && identity_tokens(&segments[later]) == identity
        });
        if superseded {
            outcomes[index] = CheckOutcome::Passed;
        }
    }
}

fn apply_or_fallback(
    outcomes: &mut [CheckOutcome],
    segments: &[Vec<String>],
    command: &str,
    exit: i32,
) {
    let Ok(parsed) = parser::parse_command(command) else {
        return;
    };
    if parsed.segments.is_empty() {
        return;
    }
    let mut parsed_index_for = Vec::with_capacity(segments.len());
    let mut parsed_index = 0usize;
    for segment in segments {
        let Some(found) = parsed
            .segments
            .iter()
            .enumerate()
            .skip(parsed_index)
            .find(|(_, parsed_segment)| parsed_segment.tokens == *segment)
            .map(|(index, _)| index)
        else {
            return;
        };
        parsed_index_for.push(found);
        parsed_index = found + 1;
    }
    for (index, &parsed_at) in parsed_index_for.iter().enumerate() {
        if outcomes[index] != CheckOutcome::Failed || segment_check(&segments[index]).is_none() {
            continue;
        }
        if !matches!(
            parsed.operators.get(parsed_at),
            Some(parser::ParsedOperator::Or)
        ) {
            continue;
        }
        let fallback_passed = parsed_index_for
            .iter()
            .position(|&parsed_i| parsed_i == parsed_at + 1)
            .is_some_and(|observed_i| outcomes[observed_i] == CheckOutcome::Passed)
            || (parsed.segments.len() > parsed_at + 1 && exit == 0);
        if fallback_passed {
            outcomes[index] = CheckOutcome::Ran;
        }
    }
}

fn observe_native(run: &ShellRun, context: &V2Context<'_>) -> Vec<ObservedCheck> {
    let start_dir = native_start_dir(run, context);
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut segment_depths: Vec<SegmentDepth> = Vec::new();
    let mut segment_outcomes: Vec<CheckOutcome> = Vec::new();
    let mut segment_exact: Vec<bool> = Vec::new();
    let mut segment_dirs: Vec<CheckDir> = Vec::new();
    let mut segment_zero_tests: Vec<bool> = Vec::new();
    let mut opaque_check_outcomes: Vec<CheckOutcome> = Vec::new();
    let mut opaque_check_zero: Vec<bool> = Vec::new();
    let mut opaque_kind: Option<CheckKind> = None;

    for pipe in &run.pipes {
        let dir = resolved_cwd(context.scope, context.default_dir.as_ref(), &pipe.cwd);
        for (index, stage) in pipe.stages.iter().enumerate() {
            let head_later = pipe
                .stages
                .iter()
                .skip(index + 1)
                .any(|later| invokes_head(&later.cmd));
            let unwrapped = parser::unwrap_shell(&stage.cmd);
            let plain_unwrapped = unwrapped.as_ref() != stage.cmd;
            let wrapper_inner = if plain_unwrapped {
                Some(unwrapped.into_owned())
            } else {
                parse_wrapper_inner(&stage.cmd)
            };
            if let Some(inner) = wrapper_inner {
                if plain_unwrapped {
                    let (inner_segments, inner_depths, outcome) =
                        match parser::parse_command(&inner) {
                            Ok(parsed) => {
                                let mut outcome = stage.exit.map_or(CheckOutcome::Ran, |exit| {
                                    host_outcome(&parsed, exit).0
                                });
                                if stage.zero_tests && outcome == CheckOutcome::Passed {
                                    outcome = CheckOutcome::Ran;
                                }
                                let (inner_segments, inner_depths) =
                                    filtered_parsed_segments(&parsed);
                                (inner_segments, inner_depths, outcome)
                            }
                            Err(_) => {
                                let (inner_segments, inner_depths) = fallback_segments(&inner);
                                (inner_segments, inner_depths, CheckOutcome::Ran)
                            }
                        };
                    for (segment, depth) in inner_segments.into_iter().zip(inner_depths) {
                        let zero = stage.zero_tests
                            && matches!(segment_check(&segment), Some((CheckKind::Tests, _)));
                        segments.push(segment);
                        segment_depths.push(depth);
                        segment_outcomes.push(outcome);
                        segment_exact.push(true);
                        segment_dirs.push(dir.clone());
                        segment_zero_tests.push(zero);
                    }
                } else {
                    let (outcome, inner_has_check, inner_kind) = match parser::parse_command(&inner)
                    {
                        Ok(parsed) => {
                            let mut outcome = stage
                                .exit
                                .map_or(CheckOutcome::Ran, |exit| host_outcome(&parsed, exit).0);
                            if stage.zero_tests && outcome == CheckOutcome::Passed {
                                outcome = CheckOutcome::Ran;
                            }
                            let full_has_check = parsed
                                .segments
                                .iter()
                                .any(|segment| segment_check(&segment.tokens).is_some());
                            let (inner_filtered, _) = filtered_parsed_segments(&parsed);
                            let kind = choose_kind(&inner_filtered);
                            (outcome, full_has_check, kind)
                        }
                        Err(_) => (CheckOutcome::Ran, false, None),
                    };
                    let tokens = parser::matching_tokens(&stage.cmd);
                    if !tokens.is_empty() && is_command_tokens(&tokens) {
                        segments.push(tokens);
                        segment_depths.push(SegmentDepth::default());
                        segment_outcomes.push(outcome);
                        segment_exact.push(true);
                        segment_dirs.push(dir.clone());
                        segment_zero_tests.push(stage.zero_tests);
                    }
                    if inner_has_check {
                        opaque_check_outcomes.push(outcome);
                        opaque_check_zero.push(stage.zero_tests);
                    }
                    if opaque_kind.is_none() {
                        opaque_kind = inner_kind;
                    }
                }
            } else {
                let tokens = parser::matching_tokens(&stage.cmd);
                if tokens.is_empty() || !is_command_tokens(&tokens) {
                    continue;
                }
                let outcome = native_stage_outcome(stage, head_later);
                segments.push(tokens);
                segment_depths.push(SegmentDepth::default());
                segment_outcomes.push(outcome);
                segment_exact.push(true);
                segment_dirs.push(dir.clone());
                segment_zero_tests.push(stage.zero_tests);
            }
        }
    }

    apply_intra_command_retries(&mut segment_outcomes, &segments, &segment_dirs);
    apply_or_fallback(&mut segment_outcomes, &segments, context.command, run.exit);

    let mut check_outcomes = opaque_check_outcomes;
    let mut check_zero_tests = opaque_check_zero;
    for (index, segment) in segments.iter().enumerate() {
        if segment_check(segment).is_some() {
            check_outcomes.push(segment_outcomes[index]);
            check_zero_tests.push(segment_zero_tests.get(index).copied().unwrap_or(false));
        }
    }
    let outcome = if check_outcomes.contains(&CheckOutcome::Failed) {
        CheckOutcome::Failed
    } else if !check_outcomes.is_empty()
        && check_outcomes
            .iter()
            .all(|outcome| *outcome == CheckOutcome::Passed)
    {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Ran
    };
    let zero_tests = !check_outcomes.is_empty() && check_zero_tests.iter().all(|zero| *zero);
    let kind = choose_kind(&segments).or(opaque_kind);
    let dir = segments
        .iter()
        .position(|segment| segment_check(segment).is_some())
        .and_then(|index| segment_dirs.get(index).cloned())
        .or_else(|| segment_dirs.last().cloned())
        .unwrap_or_else(|| start_dir.clone());
    let foreign = context.scope.is_foreign(&dir);
    let compound = segments.len() > 1;
    vec![ObservedCheck {
        normalized_cmd: parser::normalize_command(context.command),
        tokens: parser::matching_tokens(context.command),
        segments,
        segment_depths,
        segment_outcomes,
        segment_exact,
        segment_dirs: Some(segment_dirs),
        segment_zero_tests,
        kind,
        compound,
        command: context.command.to_owned(),
        outcome,
        zero_tests,
        started_at: context.started_at,
        ended_at: context.ended_at,
        background_call: context.background_call.clone(),
        call_id: context.call_id.clone(),
        tree: context.tree,
        branch: context.branch.clone(),
        start_dir,
        dir,
        foreign,
    }]
}

fn native_stage_outcome(stage: &ShellStage, head_later: bool) -> CheckOutcome {
    if stage.exit == Some(0) {
        if stage.zero_tests {
            CheckOutcome::Ran
        } else {
            CheckOutcome::Passed
        }
    } else if stage.exit.is_none()
        || stage.exit == Some(141)
        || (stage.exit == Some(101) && head_later)
    {
        CheckOutcome::Ran
    } else {
        CheckOutcome::Failed
    }
}

fn invokes_head(command: &str) -> bool {
    if let Ok(parsed) = parser::parse_command(command) {
        return parsed.segments.iter().any(|segment| {
            segment
                .tokens
                .first()
                .is_some_and(|word| program_name(word).eq_ignore_ascii_case("head"))
        });
    }
    parser::matching_tokens(command)
        .first()
        .is_some_and(|word| program_name(word).eq_ignore_ascii_case("head"))
}

fn choose_kind(segments: &[Vec<String>]) -> Option<CheckKind> {
    let mut first = None;
    for tokens in segments {
        let Some((kind, _)) = segment_check(tokens) else {
            continue;
        };
        if kind == CheckKind::Tests {
            return Some(kind);
        }
        if first.is_none() {
            first = Some(kind);
        }
    }
    first
}

fn fallback_segments(command: &str) -> (Vec<Vec<String>>, Vec<SegmentDepth>) {
    let parsed = parser::parse_command_or_fallback(command);
    parsed
        .segments
        .into_iter()
        .filter(|segment| !segment.tokens.is_empty() && is_command_tokens(&segment.tokens))
        .map(|segment| {
            (
                segment.tokens,
                SegmentDepth {
                    start: segment.depth,
                    exec: segment.depth,
                    end: segment.depth,
                },
            )
        })
        .unzip()
}

fn observe_host(run: &ShellRun, context: &V2Context<'_>) -> ObservedCheck {
    let command = context.command;
    let parsed = parser::parse_command(command);
    let piped = match &parsed {
        Ok(parsed) => parsed.flags.has_pipe,
        Err(_) => parser::parse_command_or_fallback(command).flags.has_pipe,
    };
    let (
        segments,
        segment_depths,
        single_check,
        and_only_chain,
        kind,
        compound,
        outcome,
        parsed_ok,
        zero_tests,
    ) = match &parsed {
        Ok(parsed) => {
            let full_segments: Vec<Vec<String>> = parsed
                .segments
                .iter()
                .map(|segment| segment.tokens.clone())
                .collect();
            let full_depths: Vec<SegmentDepth> = parsed
                .segments
                .iter()
                .map(|segment| SegmentDepth {
                    start: segment.depth,
                    exec: segment.depth,
                    end: segment.depth,
                })
                .collect();
            let (outcome, single_check, and_only_chain) = host_outcome(parsed, run.exit);
            let compound = full_segments.len() > 1 || parsed.flags.has_control_flow;
            let mut segments = Vec::new();
            let mut segment_depths = Vec::new();
            for (tokens, depth) in full_segments.into_iter().zip(full_depths) {
                if tokens.is_empty() || !is_command_tokens(&tokens) {
                    continue;
                }
                segments.push(tokens);
                segment_depths.push(depth);
            }
            let kind = choose_kind(&segments).or_else(|| detect_command(command).map(|(k, _)| k));
            let test_runners: Vec<_> = parsed
                .segments
                .iter()
                .filter_map(|segment| match segment_check(&segment.tokens) {
                    Some((CheckKind::Tests, runner)) => Some(runner),
                    _ => None,
                })
                .collect();
            let zero_tests = run.exit == 0
                && test_runners.len() == 1
                && !piped
                && ran_zero_tests(test_runners[0], context.output);
            (
                segments,
                segment_depths,
                single_check,
                and_only_chain,
                kind,
                compound,
                outcome,
                true,
                zero_tests,
            )
        }
        Err(_) => {
            let (segments, segment_depths) = fallback_segments(command);
            let kind = detect_command(command).map(|(kind, _)| kind);
            let compound = segments.len() > 1;
            let test_runners: Vec<_> = segments
                .iter()
                .filter_map(|tokens| match segment_check(tokens) {
                    Some((CheckKind::Tests, runner)) => Some(runner),
                    _ => None,
                })
                .collect();
            let zero_tests = run.exit == 0
                && test_runners.len() == 1
                && !piped
                && ran_zero_tests(test_runners[0], context.output);
            (
                segments,
                segment_depths,
                false,
                false,
                kind,
                compound,
                CheckOutcome::Ran,
                false,
                zero_tests,
            )
        }
    };
    let base_outcome = outcome;
    let mut outcome = outcome;
    if zero_tests && outcome == CheckOutcome::Passed {
        outcome = CheckOutcome::Ran;
    }
    let start_dir = resolved_cwd(context.scope, context.default_dir.as_ref(), &run.cwd);
    let dir = if parsed_ok && and_only_chain {
        dir::dir_for_observed_segments(context.scope, &start_dir, &segments, &segment_depths)
    } else {
        start_dir.clone()
    };
    let foreign = context.scope.is_foreign(&dir);
    let segment_zero_tests: Vec<bool> = segments
        .iter()
        .map(|tokens| zero_tests && matches!(segment_check(tokens), Some((CheckKind::Tests, _))))
        .collect();
    let segment_outcomes = segment_zero_tests
        .iter()
        .map(|zero| {
            if *zero {
                CheckOutcome::Ran
            } else {
                base_outcome
            }
        })
        .collect();
    let segment_exact = vec![single_check; segments.len()];
    ObservedCheck {
        normalized_cmd: parser::normalize_command(command),
        tokens: parser::matching_tokens(command),
        segments,
        segment_depths,
        segment_outcomes,
        segment_exact,
        segment_dirs: None,
        segment_zero_tests,
        kind,
        compound,
        command: command.to_owned(),
        outcome,
        zero_tests,
        started_at: context.started_at,
        ended_at: context.ended_at,
        background_call: context.background_call.clone(),
        call_id: context.call_id.clone(),
        tree: context.tree,
        branch: context.branch.clone(),
        start_dir,
        dir,
        foreign,
    }
}

/// Native stage outcome table used by tests and shared logic.
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::dir::Scope;
    use std::path::{Path, PathBuf};
    use xade_core::{ShellPipe, ShellStageWire};

    type HostCase<'a> = (
        &'a str,
        &'a str,
        &'a str,
        i32,
        CheckOutcome,
        Option<CheckKind>,
    );

    fn native_run(pipes: Vec<ShellPipe>) -> ShellRun {
        ShellRun {
            v: SHELL_RUN_SCHEMA_VERSION,
            engine: ShellEngine::Brush,
            cwd: "/repo".into(),
            start: 1000,
            end: 1100,
            exit: 0,
            pipes,
        }
    }

    fn host_run(cwd: &str, exit: i32) -> ShellRun {
        ShellRun {
            v: SHELL_RUN_SCHEMA_VERSION,
            engine: ShellEngine::Host,
            cwd: cwd.into(),
            start: 1000,
            end: 1100,
            exit,
            pipes: Vec::new(),
        }
    }

    fn pipe(cwd: &str, stages: &[(&str, Option<i32>, bool)]) -> ShellPipe {
        ShellPipe {
            cwd: cwd.into(),
            stages: stages
                .iter()
                .map(|(cmd, exit, zero_tests)| ShellStage {
                    cmd: (*cmd).into(),
                    exit: *exit,
                    zero_tests: *zero_tests,
                })
                .collect(),
        }
    }

    fn context<'a>(scope: &'a Scope, command: &'a str) -> V2Context<'a> {
        V2Context {
            command,
            output: "",
            started_at: OffsetDateTime::UNIX_EPOCH,
            ended_at: Some(OffsetDateTime::UNIX_EPOCH),
            call_id: Some("call-1".into()),
            background_call: None,
            tree: None,
            branch: None,
            default_dir: None,
            scope,
        }
    }

    fn context_with_output<'a>(
        scope: &'a Scope,
        command: &'a str,
        output: &'a str,
    ) -> V2Context<'a> {
        V2Context {
            output,
            ..context(scope, command)
        }
    }

    #[test]
    fn native_stage_outcome_rules() {
        let scope = Scope::new(Path::new("/repo"), None);
        let cases = [
            ("cargo test", Some(0), false, CheckOutcome::Passed),
            ("cargo test", Some(1), false, CheckOutcome::Failed),
            ("cargo test", None, false, CheckOutcome::Ran),
            ("cargo test", Some(0), true, CheckOutcome::Ran),
            ("cargo test", Some(101), true, CheckOutcome::Failed),
            ("cargo test", Some(141), false, CheckOutcome::Ran),
        ];
        for (command, exit, zero_tests, expected) in cases {
            let run = native_run(vec![pipe("/repo", &[(command, exit, zero_tests)])]);
            let observed = observe_run(&run, &context(&scope, command));
            assert_eq!(observed.len(), 1, "{command} {exit:?}");
            assert_eq!(observed[0].outcome, expected, "{command} {exit:?}");
            if zero_tests {
                assert!(observed[0].zero_tests, "{command}");
            }
        }

        let head = native_run(vec![pipe(
            "/repo",
            &[
                ("cargo test", Some(101), false),
                ("head -5", Some(0), false),
            ],
        )]);
        let observed = observe_run(&head, &context(&scope, ""));
        assert_eq!(observed[0].outcome, CheckOutcome::Ran);

        let tail = native_run(vec![pipe(
            "/repo",
            &[
                ("cargo test", Some(101), false),
                ("tail -5", Some(0), false),
            ],
        )]);
        let observed = observe_run(&tail, &context(&scope, "cargo test | tail -5"));
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].outcome, CheckOutcome::Failed);
        assert_eq!(observed[0].kind, Some(CheckKind::Tests));
        assert_eq!(observed[0].segments, [["cargo", "test"]]);
        assert_eq!(observed[0].segment_outcomes, [CheckOutcome::Failed]);
    }

    #[test]
    fn native_multi_pipeline_keeps_each_pipe_cwd() {
        let scope = Scope::new(Path::new("/repo"), None);
        let run = native_run(vec![
            pipe("/repo/a", &[("cargo test", Some(0), false)]),
            pipe("/repo/b", &[("cargo clippy", Some(0), false)]),
        ]);
        let observed = observe_run(&run, &context(&scope, ""));
        assert_eq!(observed.len(), 1);
        assert_eq!(
            observed[0].segment_dirs,
            Some(vec![
                CheckDir::Known(PathBuf::from("/repo/a")),
                CheckDir::Known(PathBuf::from("/repo/b")),
            ])
        );
        assert_eq!(observed[0].dir, CheckDir::Known(PathBuf::from("/repo/a")));
        assert_eq!(observed[0].outcome, CheckOutcome::Passed);
    }

    #[test]
    fn native_nested_shell_stages_follow_host_rules() {
        let scope = Scope::new(Path::new("/repo"), None);
        let pass = native_run(vec![pipe(
            "/repo",
            &[("sh -c 'cargo test'", Some(0), false)],
        )]);
        let observed = observe_run(&pass, &context(&scope, "cargo test"));
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].outcome, CheckOutcome::Passed);
        assert_eq!(observed[0].segments, [["cargo", "test"]]);
        assert_eq!(observed[0].kind, Some(CheckKind::Tests));

        let fail = native_run(vec![pipe(
            "/repo",
            &[("sh -c 'cargo test'", Some(101), false)],
        )]);
        let observed = observe_run(&fail, &context(&scope, "cargo test"));
        assert_eq!(observed[0].outcome, CheckOutcome::Failed);

        let masked = native_run(vec![pipe(
            "/repo",
            &[("bash -c 'cargo test || true'", Some(0), false)],
        )]);
        let observed = observe_run(&masked, &context(&scope, "cargo test || true"));
        assert_eq!(observed[0].outcome, CheckOutcome::Ran);
        assert_eq!(observed[0].kind, Some(CheckKind::Tests));
    }

    #[test]
    fn host_zero_tests_uses_the_tool_output() {
        let scope = Scope::new(Path::new("/repo"), None);
        let zero_output = "test result: ok. 0 passed; 0 failed; 0 ignored\n";
        let run = host_run("/repo", 0);
        let observed = observe_run(
            &run,
            &context_with_output(&scope, "cargo test nope", zero_output),
        );
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].outcome, CheckOutcome::Ran);
        assert!(observed[0].zero_tests);
        assert_eq!(observed[0].segment_zero_tests, [true]);
    }

    #[test]
    fn failed_test_summary_is_never_zero_tests() {
        let failed =
            "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
        let stage = ShellStageWire {
            cmd: "cargo test".into(),
            exit: Some(101),
            out: Some(failed.into()),
            cut: false,
        };
        assert!(!stage_ran_zero_tests(&stage, None, false));
        let run = native_run(vec![pipe(
            "/repo",
            &[("cargo test", Some(101), true), ("tail -5", Some(0), false)],
        )]);
        let scope = Scope::new(Path::new("/repo"), None);
        let observed = observe_run(&run, &context_with_output(&scope, "cargo test", failed));
        assert_eq!(observed[0].outcome, CheckOutcome::Failed);
        assert_eq!(observed[0].segments[0], ["cargo", "test"]);
    }

    #[test]
    fn stage_ran_zero_tests_skips_cut_and_uses_tool_output_for_final_stage() {
        let zero_output = "test result: ok. 0 passed; 0 failed; 0 ignored\n";
        let stage = ShellStageWire {
            cmd: "cargo test".into(),
            exit: Some(0),
            out: Some(zero_output.into()),
            cut: false,
        };
        assert!(stage_ran_zero_tests(&stage, None, false));

        let cut = ShellStageWire {
            cmd: "cargo test".into(),
            exit: Some(0),
            out: Some(zero_output.into()),
            cut: true,
        };
        assert!(!stage_ran_zero_tests(&cut, Some(zero_output), true));

        let final_stage = ShellStageWire {
            cmd: "cargo test".into(),
            exit: Some(0),
            out: None,
            cut: false,
        };
        assert!(stage_ran_zero_tests(&final_stage, Some(zero_output), true));
        assert!(!stage_ran_zero_tests(
            &final_stage,
            Some(zero_output),
            false
        ));
        assert!(!stage_ran_zero_tests(
            &final_stage,
            Some("test result: ok. 3 passed; 0 failed\n"),
            true
        ));

        let non_test = ShellStageWire {
            cmd: "cargo build".into(),
            exit: Some(0),
            out: Some(zero_output.into()),
            cut: false,
        };
        assert!(!stage_ran_zero_tests(&non_test, None, false));
    }

    #[test]
    fn host_fallback_rules() {
        let scope = Scope::new(Path::new("/repo"), None);
        let cases: &[HostCase<'_>] = &[
            (
                "single pass",
                "cargo test",
                "/repo",
                0,
                CheckOutcome::Passed,
                Some(CheckKind::Tests),
            ),
            (
                "single fail",
                "cargo test",
                "/repo",
                1,
                CheckOutcome::Failed,
                Some(CheckKind::Tests),
            ),
            (
                "and pass",
                "cd sub && cargo test",
                "/repo",
                0,
                CheckOutcome::Passed,
                Some(CheckKind::Tests),
            ),
            (
                "and fail",
                "cd sub && cargo test",
                "/repo",
                1,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "pipe pass",
                "cargo test | tail -5",
                "/repo",
                0,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "pipe fail",
                "cargo test | tail -5",
                "/repo",
                1,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "semicolon",
                "cd sub; cargo test",
                "/repo",
                0,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "or",
                "cargo test || echo x",
                "/repo",
                0,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "background",
                "cargo test &",
                "/repo",
                0,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "control flow",
                "for i in 1 2; do cargo test; done",
                "/repo",
                0,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "control flow fail",
                "if true; then cargo test; fi",
                "/repo",
                1,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
            (
                "parse failure",
                "cargo test |",
                "/repo",
                0,
                CheckOutcome::Ran,
                Some(CheckKind::Tests),
            ),
        ];
        for (name, command, cwd, exit, expected, kind) in cases {
            let run = host_run(cwd, *exit);
            let observed = observe_run(&run, &context(&scope, command));
            assert_eq!(observed.len(), 1, "{name}");
            assert_eq!(observed[0].outcome, *expected, "{name}");
            assert_eq!(observed[0].kind, *kind, "{name}");
        }

        let run = host_run("/repo", 0);
        let observed = observe_run(&run, &context(&scope, "cd sub && cargo test"));
        assert_eq!(observed[0].dir, CheckDir::Known(PathBuf::from("/repo/sub")));
        assert_eq!(
            observed[0].start_dir,
            CheckDir::Known(PathBuf::from("/repo"))
        );
    }
}
