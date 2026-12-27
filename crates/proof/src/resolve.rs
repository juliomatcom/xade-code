//! Resolving observed shell runs and the model's report into check rows.

use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use xade_core::checks::{ReportedCheck, ReportedStatus};

use crate::detect::{segment_check, short_command, CheckOutcome};
use crate::dir::{self, CheckDir, EditEvent, Scope, SegmentDepth};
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
    /// The git branch stored with the matched run, when known.
    pub branch: Option<String>,
    /// The folder the matched run ran in; `None` for unobserved or skipped rows.
    pub dir: Option<CheckDir>,
    /// Whether the matched run ran outside the session folder, in a nested worktree, or in an
    /// unknown folder.
    pub foreign: bool,
    /// A later edit-tool call in the turn touched a file under a foreign `dir`.
    pub foreign_edited_after: bool,
    /// Where foreign edits went when this row ran in the session folder instead.
    pub wrong_checkout: Option<PathBuf>,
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
                branch: None,
                dir: None,
                foreign: false,
                foreign_edited_after: false,
                wrong_checkout: None,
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
    scope: &Scope,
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
                if obs.outcome == CheckOutcome::Failed && observed_fixed(obs, observed, None, scope)
                {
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
                        failed.outcome == CheckOutcome::Failed
                            && fixes(obs, failed, observed, None, scope)
                    });
                rows.push(CheckRow {
                    status,
                    name: short_command(&obs.command),
                    description: String::new(),
                    detail: detail_for_observed(scope, &obs.command, &obs.dir, &obs.start_dir),
                    detail_is_command: true,
                    started_at,
                    ended_at,
                    no_tests,
                    was_failing,
                    output_call: obs.call_id.clone(),
                    tree,
                    branch: obs.branch.clone(),
                    dir: Some(obs.dir.clone()),
                    foreign: obs.foreign,
                    foreign_edited_after: false,
                    wrong_checkout: None,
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
                let latest = latest_matching(observed, &check.detail, scope);
                let name = check.name.clone();
                let description = check.description.clone();
                let detail = check.detail.clone();
                let row_dir = latest.as_ref().map(|matched| matched.dir.clone());
                let row_foreign = latest.as_ref().is_some_and(|matched| matched.foreign);
                let row_detail = match &latest {
                    Some(matched) => {
                        detail_for_reported(scope, &detail, &matched.dir, &matched.start_dir)
                    }
                    None => detail.clone(),
                };
                match check.status {
                    ReportedStatus::Pass => {
                        let output_call = latest
                            .as_ref()
                            .and_then(|matched| matched.obs.call_id.clone());
                        let branch = latest.as_ref().and_then(|m| m.obs.branch.clone());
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
                                                    scope,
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
                            detail: row_detail,
                            detail_is_command: true,
                            started_at,
                            ended_at,
                            no_tests,
                            was_failing,
                            output_call,
                            tree,
                            branch,
                            dir: row_dir,
                            foreign: row_foreign,
                            foreign_edited_after: false,
                            wrong_checkout: None,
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
                        let branch = latest.as_ref().and_then(|m| m.obs.branch.clone());
                        rows.push(CheckRow {
                            status,
                            name,
                            description,
                            detail: row_detail,
                            detail_is_command: true,
                            started_at,
                            ended_at,
                            no_tests: false,
                            was_failing: false,
                            output_call,
                            tree,
                            branch,
                            dir: row_dir,
                            foreign: row_foreign,
                            foreign_edited_after: false,
                            wrong_checkout: None,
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
                        branch: None,
                        dir: None,
                        foreign: false,
                        foreign_edited_after: false,
                        wrong_checkout: None,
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
                            || latest_matching(std::slice::from_ref(obs), detail, scope).is_some())
                });
                let covered_by_pass = entries.iter().any(|(status, _, detail)| {
                    *status == ReportedStatus::Pass
                        && latest_matching(observed, detail, scope).is_some_and(|matched| {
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
                    && report
                        .iter()
                        .any(|check| reports(check, obs, observed, scope));
                if covered_by_fail || covered_by_pass || shown {
                    continue;
                }
                if status == CheckStatus::Failed
                    && observed_fixed(obs, observed, Some(report.as_slice()), scope)
                {
                    continue;
                }
                let no_tests = obs_no_tests(obs, status);
                let was_failing = status == CheckStatus::Passed
                    && observed.iter().any(|failed| {
                        failed.outcome == CheckOutcome::Failed
                            && fixes(obs, failed, observed, Some(report.as_slice()), scope)
                    });
                rows.push(CheckRow {
                    status,
                    name: short_command(&obs.command),
                    description: String::new(),
                    detail: detail_for_observed(scope, &obs.command, &obs.dir, &obs.start_dir),
                    detail_is_command: true,
                    started_at: Some(obs.started_at),
                    ended_at: obs.ended_at,
                    no_tests,
                    was_failing,
                    output_call: obs.call_id.clone(),
                    tree: obs.tree,
                    branch: obs.branch.clone(),
                    dir: Some(obs.dir.clone()),
                    foreign: obs.foreign,
                    foreign_edited_after: false,
                    wrong_checkout: None,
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
    scope: &Scope,
    edits: &[EditEvent],
) {
    if rows.is_empty() || (observed.is_empty() && report.is_none()) {
        return;
    }
    let normal_edit = edits
        .iter()
        .any(|edit| !scope.is_foreign(&CheckDir::Known(edit.path.clone())));
    for row in rows.iter_mut() {
        if normal_edit {
            row.wrong_checkout = None;
        }
        if row.detail_is_command {
            if !row.detail.trim().is_empty() {
                if let Some(matched) =
                    latest_matching_for(observed, &row.detail, scope, row.dir.as_ref())
                {
                    apply_later_match(row, &matched, observed, report, scope, edits);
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
        if let Some(matched) = latest_matching_for(observed, &check.detail, scope, row.dir.as_ref())
        {
            if apply_later_match(row, &matched, observed, Some(report), scope, edits) {
                row.detail =
                    detail_for_reported(scope, &check.detail, &matched.dir, &matched.start_dir);
                row.detail_is_command = true;
            }
        } else if check.status == ReportedStatus::Fail {
            row.status = CheckStatus::Failed;
            row.detail = check.detail.clone();
            row.detail_is_command = true;
            row.dir = None;
            row.foreign = false;
            row.foreign_edited_after = false;
            row.wrong_checkout = None;
            row.branch = None;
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
    scope: &Scope,
) -> bool {
    report.is_some_and(|report| {
        report.iter().any(|check| {
            check.status == ReportedStatus::Pass
                && latest_matching(observed, &check.detail, scope)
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
    scope: &Scope,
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
            if reported_pass_for(observed, report, matched, scope) {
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
    scope: &Scope,
    edits: &[EditEvent],
) -> bool {
    let Some(status) = later_check_status(row, matched, observed, report, scope) else {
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
    row.branch = matched.obs.branch.clone();
    row.dir = Some(matched.dir.clone());
    row.foreign = matched.foreign;
    row.detail = detail_for_reported(scope, &row.detail, &matched.dir, &matched.start_dir);
    row.foreign_edited_after = foreign_edited_after(matched, edits);
    if matched.foreign {
        row.wrong_checkout = None;
    }
    true
}

fn foreign_edited_after(matched: &ObservedMatch<'_>, edits: &[EditEvent]) -> bool {
    if !matched.foreign {
        return false;
    }
    let CheckDir::Known(dir) = &matched.dir else {
        return false;
    };
    let after = matched.obs.ended_at.unwrap_or(matched.obs.started_at);
    edits
        .iter()
        .any(|edit| edit.created_at > after && dir::path_inside(&edit.path, dir))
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
    scope: &Scope,
) -> bool {
    check.status != ReportedStatus::Skip
        && latest_matching(observed, &check.detail, scope)
            .is_some_and(|matched| std::ptr::eq(matched.obs, obs))
}

/// Whether a background command has a row: a check Xade recognizes, or one the report names.
pub(crate) fn has_background_row(
    report: Option<&[ReportedCheck]>,
    observed: &[ObservedCheck],
    scope: &Scope,
) -> bool {
    observed.iter().any(|obs| {
        obs.background_call.is_some()
            && (obs.kind.is_some()
                || report
                    .unwrap_or_default()
                    .iter()
                    .any(|check| reports(check, obs, observed, scope)))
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
    scope: &Scope,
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
                    && latest_matching(observed, &check.detail, scope).is_some_and(|matched| {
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
    scope: &Scope,
) -> bool {
    let failed_segments = check_segments(failed);
    if failed_segments.is_empty() {
        return false;
    }
    let same_dir = matches!(
        (&later.dir, &failed.dir),
        (CheckDir::Known(later), CheckDir::Known(failed)) if later == failed
    );
    later.started_at > failed.started_at
        && later.kind == failed.kind
        && same_dir
        && later_passes(later, observed, report, scope)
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
    scope: &Scope,
) -> bool {
    observed
        .iter()
        .any(|later| fixes(later, obs, observed, report, scope))
}

pub(crate) struct ObservedMatch<'a> {
    obs: &'a ObservedCheck,
    outcome: CheckOutcome,
    /// Whether the outcome belongs to the reported steps and not to others in the same command:
    /// they are all of its steps, or each has its own printed exit code.
    exact: bool,
    /// The folder the matched steps ran in, after any `cd` before them.
    dir: CheckDir,
    foreign: bool,
    /// The folder the command started in before its own `cd`.
    start_dir: CheckDir,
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
    scope: &Scope,
) -> Option<ObservedMatch<'a>> {
    latest_matching_for(observed, reported, scope, None)
}

/// The step index used for shared folder rules: the first recognized check step, else the last
/// non-neutral matched step, or after the last step when every matched step is neutral.
fn match_dir_index(obs: &ObservedCheck, found: &[usize], only_neutral: bool) -> usize {
    if only_neutral {
        found.last().map_or(0, |i| i + 1)
    } else {
        found
            .iter()
            .copied()
            .find(|&i| segment_check(&obs.segments[i]).is_some())
            .or_else(|| found.last().copied())
            .unwrap_or(0)
    }
}

/// The folder of the steps matched to a reported check.
fn dir_for_match(
    scope: &Scope,
    obs: &ObservedCheck,
    found: &[usize],
    only_neutral: bool,
) -> CheckDir {
    let index = match_dir_index(obs, found, only_neutral);
    dir::dir_for_window(
        scope,
        &obs.start_dir,
        &obs.segments,
        &obs.segment_depths,
        index,
    )
}

fn latest_matching_for<'a>(
    observed: &'a [ObservedCheck],
    reported: &str,
    scope: &Scope,
    required_dir: Option<&CheckDir>,
) -> Option<ObservedMatch<'a>> {
    let reported = unwrap_shell(reported);
    let reported_segments = dir::parsed_segments_filtered(reported.as_ref());
    let reported_tokens: Vec<Vec<String>> = reported_segments
        .iter()
        .map(|segment| segment.tokens.clone())
        .collect();
    let reported_depths: Vec<SegmentDepth> = reported_segments
        .iter()
        .map(|segment| segment.depth)
        .collect();
    let mut steps = reported_tokens.clone();
    let all_steps = steps.clone();
    let raw_reported_dir = cd_dir(&all_steps);
    let reported_has_dir = dir::has_dir_step_before(&reported_tokens, &reported_depths);
    let reported_dir = dir::dir_for_observed_segments(
        scope,
        &scope.session_dir(),
        &reported_tokens,
        &reported_depths,
    );
    let reported_key = dir::raw_dir_key_before(&reported_tokens, &reported_depths);
    let reported_foreign = reported_has_dir && scope.is_foreign(&reported_dir);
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
            let obs_dir = dir_for_match(scope, obs, found, only_neutral);
            let step = match_dir_index(obs, found, only_neutral);
            let obs_key_for = || dir::raw_dir_key_to(&obs.segments, &obs.segment_depths, step);
            if let Some(required) = required_dir {
                let same = match (required, &obs_dir) {
                    (CheckDir::Known(a), CheckDir::Known(b)) => a == b,
                    (CheckDir::Unknown, CheckDir::Unknown) => reported_key == obs_key_for(),
                    _ => false,
                };
                if !same {
                    return None;
                }
            }
            if reported_foreign {
                let obs_key = obs_key_for();
                let same = match (&reported_dir, &obs_dir) {
                    (CheckDir::Known(a), CheckDir::Known(b)) => a == b,
                    (CheckDir::Unknown, CheckDir::Unknown) => reported_key == obs_key,
                    _ => false,
                };
                if !same {
                    return None;
                }
            } else if other_dir(raw_reported_dir, cd_dir(&obs.segments[..step])) {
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
            let foreign = scope.is_foreign(&obs_dir);
            Some(ObservedMatch {
                obs,
                outcome,
                exact: found.len() == own.len()
                    || found
                        .iter()
                        .all(|&i| obs.segment_exact.get(i).copied().unwrap_or(false)),
                dir: obs_dir,
                foreign,
                start_dir: obs.start_dir.clone(),
            })
        })
        .max_by_key(|matched| matched.obs.started_at)
}

fn quote_cd_path(path: &Path) -> String {
    let raw = path.display().to_string();
    if cfg!(windows) {
        format!("\"{}\"", raw.replace('"', "\\\""))
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

/// Rewrites the leading `cd` segments (or prefixes one) so the detail resolves to `target` from
/// the session folder.
fn rewrite_cd_prefix(detail: &str, target: &Path) -> String {
    let trimmed = detail.trim();
    let segments = split_segments(trimmed);
    let base = trimmed.as_ptr() as usize;
    let mut cut = 0usize;
    let mut consumed = false;
    for segment in segments {
        let tokens = matching_tokens(segment);
        if tokens.is_empty() {
            continue;
        }
        if tokens.first().map(String::as_str) != Some("cd") {
            break;
        }
        let start = (segment.as_ptr() as usize).saturating_sub(base);
        cut = start + segment.len();
        consumed = true;
        let rest = &trimmed[cut..];
        let after_ws = rest.trim_start();
        cut += rest.len() - after_ws.len();
        if after_ws.starts_with("&&") {
            cut += 2;
        } else if after_ws.starts_with(';') || after_ws.starts_with('\n') {
            cut += 1;
        } else {
            cut = start;
            break;
        }
        let tail = &trimmed[cut..];
        let tail_trimmed = tail.trim_start();
        cut += tail.len() - tail_trimmed.len();
    }
    let suffix = if consumed {
        trimmed[cut..].trim_start()
    } else {
        trimmed
    };
    let cd = format!("cd {}", quote_cd_path(target));
    if suffix.is_empty() {
        cd
    } else {
        format!("{cd} && {suffix}")
    }
}

fn detail_resolves_to(scope: &Scope, detail: &str, target: &Path) -> bool {
    matches!(
        dir::command_dir_in_scope(scope, detail),
        CheckDir::Known(path) if path == target
    )
}

fn prefix_cd(scope: &Scope, detail: &str, start: &CheckDir) -> Option<String> {
    match start {
        CheckDir::Known(path) if !scope.is_root_check(start) => {
            let trimmed = detail.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(format!("cd {} && {trimmed}", quote_cd_path(path)))
            }
        }
        _ => None,
    }
}

/// The detail of an observed-only row: prefix the folder the shell started in when it differs
/// from the session folder, otherwise leave the command alone.
pub(crate) fn detail_for_observed(
    scope: &Scope,
    detail: &str,
    dir: &CheckDir,
    start_dir: &CheckDir,
) -> String {
    let CheckDir::Known(target) = dir else {
        return detail.to_string();
    };
    if detail_resolves_to(scope, detail, target) {
        return detail.to_string();
    }
    if !scope.is_root_check(start_dir) {
        if let Some(candidate) = prefix_cd(scope, detail, start_dir) {
            return candidate;
        }
    }
    detail.to_string()
}

/// The detail of a reported row: leave it when it resolves to the row folder; else try the
/// matched run's starting folder as a prefix; only then replace/prepend the leading `cd`.
pub(crate) fn detail_for_reported(
    scope: &Scope,
    detail: &str,
    dir: &CheckDir,
    start_dir: &CheckDir,
) -> String {
    let CheckDir::Known(target) = dir else {
        return detail.to_string();
    };
    if detail_resolves_to(scope, detail, target) {
        return detail.to_string();
    }
    if let Some(candidate) = prefix_cd(scope, detail, start_dir) {
        if detail_resolves_to(scope, &candidate, target) {
            return candidate;
        }
    }
    rewrite_cd_prefix(detail, target)
}
