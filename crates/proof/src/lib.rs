//! What a finished turn's checks prove.

mod detect;
mod observe;
mod resolve;
mod shell;
mod staleness;
mod tree_print;

pub use xade_core::checks::*;

pub use detect::{is_check, short_command};
pub use resolve::{order_rows, reported_rows, tone, CheckRow, CheckStatus, CheckTone};
pub use shell::{
    call_command, check_command, is_env_assignment, is_shell_tool, shell_command, starts_with_ci,
};
pub use staleness::{newest_edit_time, LastEdit, StaleReason};
pub use tree_print::{tree_print, PrintError, TreePrint};

use std::collections::HashSet;

use time::OffsetDateTime;
use xade_core::{LocalCheckRun, Message, ProviderId, Role};

use crate::observe::{observed_local_checks, observed_shell_checks};
use crate::resolve::{has_background_row, resolve_checks};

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

/// Checks the turn's last ```checks block against the commands it ran.
pub fn evaluate(
    turn: &[Message],
    provider: ProviderId,
    running: &HashSet<String>,
) -> ChecksSummary {
    let block = turn
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .rev()
        .find_map(|m| xade_core::checks::last_block(&m.content_text));
    evaluate_block(turn, provider, running, block)
}

/// Same, for a caller that already parsed the reply.
pub fn evaluate_block(
    turn: &[Message],
    provider: ProviderId,
    running: &HashSet<String>,
    block: Option<ChecksBlock>,
) -> ChecksSummary {
    let observed = observed_shell_checks(turn, provider, running);
    let (view, checks_off, report) = match block {
        Some(ChecksBlock::View) => (true, false, None),
        Some(ChecksBlock::Off) => (false, true, None),
        Some(ChecksBlock::Report(report)) => (false, false, Some(report)),
        None => (false, false, None),
    };
    let checks_cut = report.as_ref().map_or(0, |report| report.cut);
    let reported = report.is_some();
    let report = report.map(|report| report.checks);
    let background = has_background_row(report.as_deref(), &observed);
    let checks = resolve_checks(report, &observed);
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

/// Whether a local check run finished without proving a clear pass or fail for its command.
pub fn local_run_inconclusive(run: &LocalCheckRun) -> bool {
    crate::observe::local_run_inconclusive(run)
}

/// Updates a finished turn's check rows from shell runs and checks reports in later turns and
/// local check reruns started after the turn ended, so a rerun of the same check changes its row
/// in place.
pub fn apply_later_turns(
    rows: &mut [CheckRow],
    turn_ended_at: Option<OffsetDateTime>,
    later_messages: &[Message],
    local_runs: &[LocalCheckRun],
    provider: ProviderId,
    running: &HashSet<String>,
) {
    let mut observed = observed_shell_checks(later_messages, provider, running);
    observed.extend(observed_local_checks(local_runs, turn_ended_at));
    let report = later_messages
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .rev()
        .find_map(|m| match xade_core::checks::last_block(&m.content_text) {
            Some(ChecksBlock::Report(report)) => Some(report),
            _ => None,
        });
    resolve::apply_later_checks(rows, &observed, report.as_deref());
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
