//! What a finished turn's checks prove.

mod detect;
mod dir;
mod observe;
mod parser;
mod resolve;
mod shell;
mod staleness;
mod tree_print;
mod v2;

pub use xade_core::checks::*;

pub use detect::{is_check, is_test_command, short_command};
pub use dir::{
    command_dir, edit_paths, is_edit_tool, is_foreign_dir, payload_paths, tool_check_dir,
    unresolved_cd_text, CheckDir, CheckState,
};
pub use observe::checked_xade_paths;
pub use resolve::{order_rows, reported_rows, tone, CheckRow, CheckStatus, CheckTone};
pub use shell::{
    call_command, check_command, is_env_assignment, is_shell_tool, shell_command, starts_with_ci,
};
pub use staleness::{newest_edit_time, LastEdit, StaleReason};
pub use tree_print::{tree_print, PrintError, TreePrint};
pub use v2::stage_ran_zero_tests;

#[cfg(test)]
use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use xade_core::{LocalCheckRun, Message, ProviderId, Role, TurnCheckRun};

use crate::dir::{EditEvent, Scope};
use crate::observe::{observe_turn_check, observed_local_checks, observed_shell_checks};
use crate::parser::normalize_command;
use crate::resolve::{has_background_row, resolve_checks};

#[cfg(test)]
thread_local! {
    static VISITED: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn count_visit() {
    VISITED.with(|visited| visited.set(visited.get() + 1));
}

#[cfg(test)]
pub(crate) fn take_visited() -> usize {
    VISITED.with(|visited| visited.replace(0))
}

/// What a finished turn's checks prove.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChecksSummary {
    pub checks: Vec<CheckRow>,
    pub background: bool,
    pub checks_cut: usize,
    pub view: bool,
    pub checks_off: bool,
    pub reported: bool,
    pub saw_failure: bool,
}

/// Checks a turn's last ```checks block against the commands it ran.
pub fn evaluate(
    turn: &[Message],
    provider: ProviderId,
    running: &HashSet<String>,
    session_cwd: &Path,
    state: &mut CheckState,
) -> ChecksSummary {
    let block = turn
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .rev()
        .find_map(|m| xade_core::checks::last_block(&m.content_text));
    evaluate_block(turn, provider, running, block, session_cwd, state, None)
}

/// Same, for a caller that already parsed the reply and has the turn's automatic check run.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_block(
    turn: &[Message],
    provider: ProviderId,
    running: &HashSet<String>,
    block: Option<ChecksBlock>,
    session_cwd: &Path,
    state: &mut CheckState,
    turn_check: Option<&TurnCheckRun>,
) -> ChecksSummary {
    let home = xade_core::proc::home_dir();
    let scope = Scope::new(session_cwd, home.as_deref());
    let observed = observed_shell_checks(turn, provider, running, state, &scope);
    let (view, checks_off, report) = match block {
        Some(ChecksBlock::View) => (true, false, None),
        Some(ChecksBlock::Off) => (false, true, None),
        Some(ChecksBlock::Report(report)) => (false, false, Some(report)),
        None => (false, false, None),
    };
    let checks_cut = report.as_ref().map_or(0, |report| report.cut);
    let reported = report.is_some();
    let report = report.map(|report| report.checks);
    let background = has_background_row(report.as_deref(), &observed, &scope);
    let mut checks = resolve_checks(report, &observed, &scope);
    let edits = edit_events(turn, &scope);
    finish_rows(&mut checks, state, &scope, &edits);
    if let Some(run) = turn_check {
        apply_turn_check(&mut checks, run, &scope);
    }
    let saw_failure = checks.iter().any(|row| row.status == CheckStatus::Failed);
    ChecksSummary {
        checks,
        background,
        checks_cut,
        view,
        checks_off,
        reported,
        saw_failure,
    }
}

fn apply_turn_check(checks: &mut Vec<CheckRow>, run: &TurnCheckRun, scope: &Scope) {
    let obs = observe_turn_check(run, scope);
    let mut rows = resolve_checks(None, std::slice::from_ref(&obs), scope);
    let Some(mut new_row) = rows.pop() else {
        return;
    };
    if new_row.started_at.is_none() {
        new_row.started_at = Some(obs.started_at);
        new_row.ended_at = obs.ended_at;
    }
    if let Some(existing) = checks
        .iter_mut()
        .find(|row| row.detail_is_command && normalize_command(&row.detail) == obs.normalized_cmd)
    {
        let name = std::mem::take(&mut existing.name);
        let description = std::mem::take(&mut existing.description);
        let detail = std::mem::take(&mut existing.detail);
        let detail_is_command = existing.detail_is_command;
        let was_failing = existing.was_failing;
        let previous_status = existing.status;
        new_row.name = name;
        new_row.description = description;
        new_row.detail = detail;
        new_row.detail_is_command = detail_is_command;
        new_row.was_failing = match new_row.status {
            CheckStatus::Passed if previous_status == CheckStatus::Failed => true,
            CheckStatus::Failed => false,
            _ => was_failing || new_row.was_failing,
        };
        *existing = new_row;
    } else {
        checks.push(new_row);
    }
    order_rows(checks);
}

/// Successful edit-tool file paths in `messages`, with their call times.
fn edit_events(messages: &[Message], scope: &Scope) -> Vec<EditEvent> {
    let results = messages
        .iter()
        .filter(|m| m.role == Role::ToolResult && !m.is_error)
        .filter_map(|m| Some((m.tool_use_id.as_deref()?, m)))
        .collect::<std::collections::HashMap<_, _>>();
    let mut edits = Vec::new();
    for call in messages.iter().filter(|m| m.role == Role::ToolCall) {
        #[cfg(test)]
        count_visit();
        let Some(tool) = call.tool_name.as_deref() else {
            continue;
        };
        if !dir::is_edit_tool(tool) {
            continue;
        }
        if call
            .tool_use_id
            .as_deref()
            .is_none_or(|id| !results.contains_key(id))
        {
            continue;
        }
        let payload = call.tool_payload_json.as_deref().unwrap_or_default();
        for path in dir::edit_paths(tool, payload, scope.session_path()) {
            edits.push(EditEvent {
                path: scope.map_to_session(path),
                created_at: call.created_at,
            });
        }
    }
    edits
}

fn relevant_foreign_root(scope: &Scope, path: &Path, used_foreign: &[PathBuf]) -> Option<PathBuf> {
    if let Some(root) = scope.nested_worktree_of(path) {
        return Some(root);
    }
    used_foreign
        .iter()
        .filter(|dir| dir::path_inside(path, dir))
        .max_by_key(|dir| dir.as_os_str().len())
        .cloned()
}

fn finish_rows(rows: &mut [CheckRow], state: &CheckState, scope: &Scope, edits: &[EditEvent]) {
    let used_foreign = state.used_foreign();
    let mut wrong_root = None;
    let mut has_normal_edit = false;
    for edit in edits {
        if let Some(root) = relevant_foreign_root(scope, &edit.path, used_foreign) {
            if wrong_root.is_none() {
                wrong_root = Some(root);
            }
        } else if !scope.is_foreign(&CheckDir::Known(edit.path.clone())) {
            has_normal_edit = true;
        }
    }
    if has_normal_edit {
        wrong_root = None;
    }
    for row in rows.iter_mut() {
        row.foreign_edited_after = if row.foreign {
            match &row.dir {
                Some(CheckDir::Known(dir)) => {
                    row.ended_at.or(row.started_at).is_some_and(|after| {
                        edits.iter().any(|edit| {
                            edit.created_at > after && dir::path_inside(&edit.path, dir)
                        })
                    })
                }
                _ => false,
            }
        } else {
            false
        };
        if let Some(root) = &wrong_root {
            if !row.foreign && matches!(row.dir, Some(CheckDir::Known(_))) {
                row.wrong_checkout = Some(root.clone());
            }
        }
    }
}

/// Whether a local check run finished without proving a clear pass or fail for its command.
pub fn local_run_inconclusive(run: &LocalCheckRun) -> bool {
    crate::observe::local_run_inconclusive(run)
}

/// Updates a finished turn's check rows from shell runs and checks reports in later turns and
/// local check reruns started after the turn ended, so a rerun of the same check changes its row
/// in place.
#[allow(clippy::too_many_arguments)]
pub fn apply_later_turns(
    rows: &mut [CheckRow],
    turn_ended_at: Option<OffsetDateTime>,
    later_messages: &[Message],
    local_runs: &[LocalCheckRun],
    provider: ProviderId,
    running: &HashSet<String>,
    session_cwd: &Path,
    state: &mut CheckState,
) {
    let home = xade_core::proc::home_dir();
    let scope = Scope::new(session_cwd, home.as_deref());
    let mut observed = observed_shell_checks(later_messages, provider, running, state, &scope);
    observed.extend(observed_local_checks(
        local_runs,
        turn_ended_at,
        state,
        &scope,
    ));
    let report = later_messages
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .rev()
        .find_map(|m| match xade_core::checks::last_block(&m.content_text) {
            Some(ChecksBlock::Report(report)) => Some(report),
            _ => None,
        });
    let edits = edit_events(later_messages, &scope);
    resolve::apply_later_checks(rows, &observed, report.as_deref(), &scope, &edits);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
