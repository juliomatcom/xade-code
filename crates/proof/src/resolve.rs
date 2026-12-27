//! Resolving observed shell runs and the model's report into check rows.

use std::path::Path;

use time::OffsetDateTime;
use xade_core::checks::{ReportedCheck, ReportedStatus};

use crate::detect::{segment_check, short_command, CheckOutcome};
use crate::observe::ObservedCheck;
use crate::shell::{matching_tokens, split_segments, unwrap_shell};
use crate::tree_print::TreePrint;

/// A row's base status before freshness is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Passed,
    /// A pass only the model reported, with no Xade confirmation of the result.
    PassedReported,
    Failed,
    NotConfirmed,
    NotRun,
    Ran,
    OutOfDate,
    /// Its background command has not ended.
    Running,
    /// Its background command ended with no result.
    Stopped,
}

/// The three badge tones: failed (red), grey (unknown/not run/out of date), passed (green).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckTone {
    Failed,
    Grey,
    Passed,
}

pub fn tone(status: CheckStatus) -> CheckTone {
    match status {
        CheckStatus::Failed => CheckTone::Failed,
        CheckStatus::Passed => CheckTone::Passed,
        CheckStatus::PassedReported
        | CheckStatus::NotRun
        | CheckStatus::NotConfirmed
        | CheckStatus::OutOfDate
        | CheckStatus::Ran
        | CheckStatus::Running
        | CheckStatus::Stopped => CheckTone::Grey,
    }
}

/// One check row/badge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRow {
    pub status: CheckStatus,
    pub name: String,
    pub description: String,
    /// The command, or the skip reason.
    pub detail: String,
    pub detail_is_command: bool,
    /// When the observed run started, for staleness; `None` when never observed.
    pub started_at: Option<OffsetDateTime>,
    /// When the observed run ended; `None` for background commands or when not observed.
    pub ended_at: Option<OffsetDateTime>,
    /// A test run that ran zero tests.
    pub no_tests: bool,
    /// A pass that was failing earlier in the turn.
    pub was_failing: bool,
    /// The tool call id of the matched run, to open its output; `None` when not observed.
    pub output_call: Option<String>,
    /// The working-tree print stored with the matched run.
    pub tree: Option<TreePrint>,
}

/// Failed, then grey, then passed; keeps model order within each group.
pub fn order_rows(rows: &mut [CheckRow]) {
    rows.sort_by_key(|row| tone(row.status));
}

/// Rows for a report drawn in a message without a result card: no Xade evidence is at hand, so
/// a reported pass is shown as reported by the model.
pub fn reported_rows(report: &[ReportedCheck]) -> Vec<CheckRow> {
    let mut rows: Vec<CheckRow> = report
        .iter()
        .map(|check| {
            let (status, detail_is_command) = match check.status {
                ReportedStatus::Pass => (CheckStatus::PassedReported, true),
                ReportedStatus::Fail => (CheckStatus::Failed, true),
                ReportedStatus::Skip => (CheckStatus::NotRun, false),
            };
            CheckRow {
                status,
                name: check.name.clone(),
                description: check.description.clone(),
                detail: check.detail.clone(),
                detail_is_command,
                started_at: None,
                ended_at: None,
                no_tests: false,
                was_failing: false,
                output_call: None,
                tree: None,
            }
        })
        .collect();
    order_rows(&mut rows);
    rows
}

/// Applies Xade's evidence to the model's report, adds omitted observed failures, and puts
/// failed rows first.
pub(crate) fn resolve_checks(
    report: Option<Vec<ReportedCheck>>,
    observed: &[ObservedCheck],
) -> Vec<CheckRow> {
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
                let tree = started_at.and(obs.tree);
                let was_failing = status == CheckStatus::Passed
                    && observed.iter().any(|failed| {
                        failed.outcome == CheckOutcome::Failed && fixes(obs, failed, observed, None)
                    });
                rows.push(CheckRow {
                    status,
                    name: short_command(&obs.command),
                    description: String::new(),
                    detail: obs.command.clone(),
                    detail_is_command: true,
                    started_at,
                    ended_at,
                    no_tests,
                    was_failing,
                    output_call: obs.call_id.clone(),
                    tree,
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
                        let (status, started_at, ended_at, no_tests, was_failing, tree) =
                            match latest {
                                None => (CheckStatus::NotConfirmed, None, None, false, false, None),
                                Some(matched) => {
                                    let (status, started_at) = match matched.outcome {
                                        CheckOutcome::Passed => {
                                            (CheckStatus::Passed, Some(matched.obs.started_at))
                                        }
                                        CheckOutcome::Ran => (
                                            CheckStatus::PassedReported,
                                            Some(matched.obs.started_at),
                                        ),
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
                                        started_at.and(matched.obs.tree),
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
                            tree,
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
                        let tree =
                            started_at.and(latest.as_ref().and_then(|matched| matched.obs.tree));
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
                            tree,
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
                        tree: None,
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
                let covered_by_fail = entries.iter().any(|(status, tokens, detail)| {
                    *status == ReportedStatus::Fail
                        && (tokens_contain(&obs.tokens, tokens)
                            || tokens_contain(tokens, &obs.tokens)
                            || latest_matching(std::slice::from_ref(obs), detail).is_some())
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
                    name: short_command(&obs.command),
                    description: String::new(),
                    detail: obs.command.clone(),
                    detail_is_command: true,
                    started_at: Some(obs.started_at),
                    ended_at: obs.ended_at,
                    no_tests,
                    was_failing,
                    output_call: obs.call_id.clone(),
                    tree: obs.tree,
                });
            }
        }
    }
    order_rows(&mut rows);
    rows
}

/// Updates a finished turn's rows from checks observed or reported in later turns. A command row
/// rerun later takes that run's status and times; a row without a command (for example `NotRun`
/// with a skip reason) picks up a later reported check with the same name and its run.
pub(crate) fn apply_later_checks(
    rows: &mut [CheckRow],
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) {
    if rows.is_empty() || (observed.is_empty() && report.is_none()) {
        return;
    }
    for row in rows.iter_mut() {
        if row.detail_is_command {
            if !row.detail.trim().is_empty() {
                if let Some(matched) = latest_matching(observed, &row.detail) {
                    apply_later_match(row, &matched, observed, report);
                }
            }
            continue;
        }
        let Some(report) = report else {
            continue;
        };
        let Some(check) = report.iter().rev().find(|check| {
            check.name.eq_ignore_ascii_case(&row.name)
                && check.status != ReportedStatus::Skip
                && !check.detail.trim().is_empty()
        }) else {
            continue;
        };
        if let Some(matched) = latest_matching(observed, &check.detail) {
            if apply_later_match(row, &matched, observed, Some(report)) {
                row.detail = check.detail.clone();
                row.detail_is_command = true;
            }
        } else if check.status == ReportedStatus::Fail {
            row.status = CheckStatus::Failed;
            row.detail = check.detail.clone();
            row.detail_is_command = true;
        }
    }
    order_rows(rows);
}

/// Whether a later `Ran` (an unknown result) is claimed as a pass by a report entry for the same
/// observed run.
fn reported_pass_for(
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
    matched: &ObservedMatch<'_>,
) -> bool {
    report.is_some_and(|report| {
        report.iter().any(|check| {
            check.status == ReportedStatus::Pass
                && latest_matching(observed, &check.detail)
                    .is_some_and(|pass| std::ptr::eq(pass.obs, matched.obs))
        })
    })
}

/// The status `matched` gives `row` in a later turn, or `None` when the row must stay unchanged.
fn later_check_status(
    row: &CheckRow,
    matched: &ObservedMatch<'_>,
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) -> Option<CheckStatus> {
    if row.status == CheckStatus::Failed && matched.obs.zero_tests {
        return None;
    }
    match matched.outcome {
        CheckOutcome::Passed => Some(CheckStatus::Passed),
        CheckOutcome::Failed if matched.exact => Some(CheckStatus::Failed),
        CheckOutcome::Failed if row.status == CheckStatus::Failed => None,
        CheckOutcome::Failed => Some(CheckStatus::NotConfirmed),
        CheckOutcome::Running => Some(CheckStatus::Running),
        CheckOutcome::Stopped => Some(CheckStatus::Stopped),
        CheckOutcome::Ran => {
            if reported_pass_for(observed, report, matched) {
                Some(CheckStatus::PassedReported)
            } else if row.status == CheckStatus::Failed {
                None
            } else {
                Some(CheckStatus::Ran)
            }
        }
    }
}

/// Applies `matched` to `row` and returns whether the row changed; a result that proves nothing
/// about a failure leaves every field (including the failure's output and times) untouched.
fn apply_later_match(
    row: &mut CheckRow,
    matched: &ObservedMatch<'_>,
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) -> bool {
    let Some(status) = later_check_status(row, matched, observed, report) else {
        return false;
    };
    let previous = row.status;
    row.status = status;
    match (matched.outcome, status) {
        (CheckOutcome::Passed, CheckStatus::Passed) if previous == CheckStatus::Failed => {
            row.was_failing = true;
        }
        (CheckOutcome::Failed, CheckStatus::Failed) => row.was_failing = false,
        _ => {}
    }
    let not_confirmed = status == CheckStatus::NotConfirmed;
    row.started_at = (!not_confirmed).then_some(matched.obs.started_at);
    row.ended_at = if not_confirmed {
        None
    } else {
        matched.obs.ended_at
    };
    row.no_tests = obs_no_tests(matched.obs, status);
    row.output_call = matched.obs.call_id.clone();
    row.tree = (status == CheckStatus::Passed)
        .then_some(matched.obs.tree)
        .flatten();
    true
}

/// Whether a row should say "0 tests ran" for its matched observation.
pub(crate) fn obs_no_tests(obs: &ObservedCheck, status: CheckStatus) -> bool {
    obs.zero_tests && matches!(status, CheckStatus::Ran | CheckStatus::PassedReported)
}

/// Whether the report entry is about this observed command.
pub(crate) fn reports(
    check: &ReportedCheck,
    obs: &ObservedCheck,
    observed: &[ObservedCheck],
) -> bool {
    check.status != ReportedStatus::Skip
        && latest_matching(observed, &check.detail)
            .is_some_and(|matched| std::ptr::eq(matched.obs, obs))
}

/// Whether a background command has a row: a check Xade recognizes, or one the report names.
pub(crate) fn has_background_row(
    report: Option<&[ReportedCheck]>,
    observed: &[ObservedCheck],
) -> bool {
    observed.iter().any(|obs| {
        obs.background_call.is_some()
            && (obs.kind.is_some()
                || report
                    .unwrap_or_default()
                    .iter()
                    .any(|check| reports(check, obs, observed)))
    })
}

pub(crate) fn tokens_contain(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Tokens that identify a check attempt: env, wrappers, redirections and pipes are already
/// stripped from segments; `--no-run` and `-j N` do not change which check it is.
pub(crate) fn identity_tokens(tokens: &[String]) -> Vec<String> {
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

pub(crate) fn same_check(a: &[String], b: &[String]) -> bool {
    tokens_contain(a, b) || tokens_contain(b, a)
}

/// The identity tokens of a check attempt's check segments; failed segments when known.
pub(crate) fn check_segments(obs: &ObservedCheck) -> Vec<Vec<String>> {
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
pub(crate) fn later_passes(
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
pub(crate) fn fixes(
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
        && !other_dir(cd_dir(&failed.segments), cd_dir(&later.segments))
        && later_passes(later, observed, report)
        && {
            let passed = check_segments(later);
            failed_segments
                .iter()
                .all(|fail| passed.iter().any(|pass| same_check(fail, pass)))
        }
}

/// Whether a failed observed check was fixed by a later passing run of the same check.
pub(crate) fn observed_fixed(
    obs: &ObservedCheck,
    observed: &[ObservedCheck],
    report: Option<&[ReportedCheck]>,
) -> bool {
    observed
        .iter()
        .any(|later| fixes(later, obs, observed, report))
}

pub(crate) struct ObservedMatch<'a> {
    obs: &'a ObservedCheck,
    outcome: CheckOutcome,
    /// Whether the outcome belongs to the reported steps and not to others in the same command:
    /// they are all of its steps, or each has its own printed exit code.
    exact: bool,
}

/// Steps that only move around, print or trim output, so they prove nothing about a check.
pub(crate) fn is_neutral_step(segment: &[String]) -> bool {
    matches!(
        segment.first().map(String::as_str),
        Some("cd" | "echo" | "printf" | "pwd" | "cat" | "head" | "tail" | "tee")
    )
}

/// The folder of the last plain `cd <dir>` in `steps`; `None` when there is none or it can't be
/// compared (`..`, `-`, `~`, variables).
fn cd_dir(steps: &[Vec<String>]) -> Option<&Path> {
    let step = steps
        .iter()
        .rev()
        .find(|step| step.first().is_some_and(|word| word == "cd"))?;
    let [_, dir] = step.as_slice() else {
        return None;
    };
    let dir = dir.trim_start_matches("./");
    let plain =
        !matches!(dir, "" | "." | "-") && !dir.contains("..") && !dir.contains(['~', '$', '`']);
    plain.then(|| Path::new(dir))
}

/// Whether both folders are known and neither can be the other seen from a different start.
fn other_dir(a: Option<&Path>, b: Option<&Path>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if !a.ends_with(b) && !b.ends_with(a))
}

/// The latest command holding every step of `reported`, in order and next to each other, neutral
/// steps aside. Green needs each of those steps proven.
pub(crate) fn latest_matching<'a>(
    observed: &'a [ObservedCheck],
    reported: &str,
) -> Option<ObservedMatch<'a>> {
    let reported = unwrap_shell(reported);
    let mut steps: Vec<Vec<String>> = split_segments(reported.as_ref())
        .into_iter()
        .map(matching_tokens)
        .filter(|segment| !segment.is_empty())
        .collect();
    let all_steps = steps.clone();
    let reported_dir = cd_dir(&all_steps);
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
            if other_dir(reported_dir, cd_dir(&obs.segments[..found[0]])) {
                return None;
            }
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
