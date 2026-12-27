//! Local check reruns: run a check command in the session folder on a dedicated thread, keep the
//! last 256 KB of output, and store the result only on the UI thread after its run is still ours.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use time::OffsetDateTime;
use xade_core::proc::LeadGroup;
use xade_core::{LocalCheckRun, SessionId};
use xade_proof::{PrintError, TreePrint};

use super::{App, Bridge, LastEdit, SessionVm, UiMsg, WriteOp};

/// The most output kept from a local check, from its end.
pub const OUTPUT_CAP: usize = 256 * 1024;

/// Why a local check produced no stored run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalCheckFailure {
    Cancelled,
    BadCwd(PathBuf),
    Spawn(String),
    ExitCode(i32),
    Wait(String),
}

/// What the runner thread sends back to the UI thread.
#[derive(Debug)]
pub struct LocalCheckReport {
    pub take_prints: bool,
    pub started_at: Option<OffsetDateTime>,
    pub before: Result<TreePrint, PrintError>,
    pub after: Result<TreePrint, PrintError>,
    pub after_at: OffsetDateTime,
    pub outcome: Result<LocalCheckRun, LocalCheckFailure>,
}

/// The local check running in a session.
#[derive(Clone)]
pub struct RunningLocalCheck {
    pub id: String,
    pub name: String,
    pub command: String,
    pub cancel: Arc<AtomicBool>,
    /// The child's process group id while it runs, 0 before spawn and once reaped.
    pub pid: Arc<AtomicU32>,
    /// The row this run started from was failed; keep a note when the result proves nothing.
    pub was_failed: bool,
}

impl RunningLocalCheck {
    /// Cancels the run and kills its process group now, without waiting for the runner poll.
    pub fn cancel_now(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let pid = self.pid.load(Ordering::SeqCst);
        if pid != 0 {
            xade_core::proc::kill_group(pid, true);
        }
    }
}

/// A request for one local run, set by a card click and started off the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCheckRequest {
    pub name: String,
    pub command: String,
    pub was_failed: bool,
}

impl SessionVm {
    /// Cancels the local check of this session, if one runs: its late done message is dropped.
    pub fn cancel_local_check(&mut self) {
        if let Some(running) = self.local_check.take() {
            running.cancel_now();
        }
    }
}

/// Starts `request` in `cwd` for `session_id`, returning the handle kept on the session.
pub fn start(
    bridge: Bridge,
    session_id: SessionId,
    cwd: PathBuf,
    take_prints: bool,
    request: LocalCheckRequest,
) -> RunningLocalCheck {
    let id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let pid = Arc::new(AtomicU32::new(0));
    let running = RunningLocalCheck {
        id: id.clone(),
        name: request.name,
        command: request.command.clone(),
        cancel: Arc::clone(&cancel),
        pid: Arc::clone(&pid),
        was_failed: request.was_failed,
    };
    let thread_bridge = bridge.clone();
    let thread_id = id.clone();
    let thread_command = request.command;
    let thread_cancel = Arc::clone(&cancel);
    let thread_pid = Arc::clone(&pid);
    let spawned = std::thread::Builder::new()
        .name("xade-local-check".into())
        .spawn(move || {
            let report = execute(
                session_id,
                &thread_id,
                &cwd,
                &thread_command,
                take_prints,
                &thread_cancel,
                &thread_pid,
            );
            thread_bridge.send(UiMsg::LocalCheckDone {
                session: session_id,
                id: thread_id,
                report,
            });
        });
    if let Err(error) = spawned {
        bridge.send(UiMsg::LocalCheckDone {
            session: session_id,
            id,
            report: LocalCheckReport {
                take_prints,
                started_at: None,
                before: Err(PrintError::Unsupported),
                after: Err(PrintError::Unsupported),
                after_at: OffsetDateTime::now_utc(),
                outcome: Err(LocalCheckFailure::Spawn(error.to_string())),
            },
        });
    }
    running
}

/// Runs one local check synchronously on the calling (dedicated) thread.
pub(crate) fn execute(
    session_id: SessionId,
    id: &str,
    cwd: &Path,
    command: &str,
    take_prints: bool,
    cancel: &AtomicBool,
    pid: &AtomicU32,
) -> LocalCheckReport {
    let now = OffsetDateTime::now_utc();
    if !cwd.is_dir() {
        return LocalCheckReport {
            take_prints,
            started_at: None,
            before: Err(PrintError::Unsupported),
            after: Err(PrintError::Unsupported),
            after_at: now,
            outcome: Err(LocalCheckFailure::BadCwd(cwd.to_path_buf())),
        };
    }
    if cancel.load(Ordering::Relaxed) {
        return LocalCheckReport {
            take_prints,
            started_at: None,
            before: Err(PrintError::Unsupported),
            after: Err(PrintError::Unsupported),
            after_at: now,
            outcome: Err(LocalCheckFailure::Cancelled),
        };
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let before = if take_prints {
        match &runtime {
            Ok(runtime) => runtime.block_on(xade_proof::tree_print(cwd)),
            Err(_) => Err(PrintError::Unsupported),
        }
    } else {
        Err(PrintError::Unsupported)
    };
    if cancel.load(Ordering::Relaxed) {
        return LocalCheckReport {
            take_prints,
            started_at: None,
            before,
            after: Err(PrintError::Unsupported),
            after_at: OffsetDateTime::now_utc(),
            outcome: Err(LocalCheckFailure::Cancelled),
        };
    }
    let started_at = OffsetDateTime::now_utc();
    let outcome = if let Some(tokens) = in_process_xade_check(command) {
        let args: Vec<OsString> = tokens[2..].iter().map(OsString::from).collect();
        let result = match &runtime {
            Ok(runtime) => {
                let cwd = cwd.to_path_buf();
                runtime.block_on(async move {
                    tokio::task::spawn_blocking(move || xade_tools::cli::check(&cwd, &args)).await
                })
            }
            Err(_) => Ok(xade_tools::cli::check(cwd, &args)),
        };
        let ended_at = OffsetDateTime::now_utc();
        if cancel.load(Ordering::Relaxed) {
            Err(LocalCheckFailure::Cancelled)
        } else {
            match result {
                Ok(result) => {
                    let mut output = result.stdout;
                    if !result.stderr.is_empty() {
                        if !output.is_empty() && !output.ends_with('\n') {
                            output.push('\n');
                        }
                        output.push_str(&result.stderr);
                    }
                    let (output, output_cut) = capped_output(output);
                    if matches!(result.code, 126 | 127) {
                        Err(LocalCheckFailure::ExitCode(result.code))
                    } else {
                        Ok(LocalCheckRun {
                            id: id.to_string(),
                            session_id,
                            command: command.to_string(),
                            exit_code: Some(result.code),
                            output,
                            started_at,
                            ended_at,
                            tree_print: None,
                            output_cut,
                        })
                    }
                }
                Err(error) => Err(LocalCheckFailure::Spawn(error.to_string())),
            }
        }
    } else {
        match run_shell(cwd, command, cancel, pid) {
            Ok((exit_code, output, output_cut)) => {
                if matches!(exit_code, Some(126 | 127)) {
                    Err(LocalCheckFailure::ExitCode(exit_code.unwrap_or_default()))
                } else {
                    Ok(LocalCheckRun {
                        id: id.to_string(),
                        session_id,
                        command: command.to_string(),
                        exit_code,
                        output,
                        started_at,
                        ended_at: OffsetDateTime::now_utc(),
                        tree_print: None,
                        output_cut,
                    })
                }
            }
            Err(failure) => Err(failure),
        }
    };
    let after_at = OffsetDateTime::now_utc();
    let cancelled =
        cancel.load(Ordering::Relaxed) || matches!(outcome, Err(LocalCheckFailure::Cancelled));
    let after = if take_prints && !cancelled {
        match &runtime {
            Ok(runtime) => runtime.block_on(xade_proof::tree_print(cwd)),
            Err(_) => Err(PrintError::Unsupported),
        }
    } else {
        Err(PrintError::Unsupported)
    };
    LocalCheckReport {
        take_prints,
        started_at: Some(started_at),
        before,
        after,
        after_at,
        outcome,
    }
}

/// Splits a plain `xade check <paths...>` command for in-process execution; `None` when any
/// shell feature is present and the shell must handle it.
fn in_process_xade_check(command: &str) -> Option<Vec<String>> {
    if command.chars().any(|c| {
        matches!(
            c,
            ';' | '&'
                | '|'
                | '<'
                | '>'
                | '('
                | ')'
                | '{'
                | '}'
                | '\n'
                | '\r'
                | '*'
                | '?'
                | '['
                | '~'
                | '$'
                | '`'
                | '#'
        )
    }) {
        return None;
    }
    let tokens = split_words(command)?;
    (tokens.len() >= 3 && tokens[0] == "xade" && tokens[1] == "check").then_some(tokens)
}

fn split_words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
                has = true;
            } else if c == '\\' && q == '"' {
                cur.push(chars.next()?);
                has = true;
            } else {
                cur.push(c);
                has = true;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                has = true;
            }
            '\\' => {
                cur.push(chars.next()?);
                has = true;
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
    if quote.is_some() {
        return None;
    }
    if has {
        words.push(cur);
    }
    Some(words)
}

fn shell_command(command: &str) -> Command {
    #[cfg(unix)]
    {
        let bash = std::env::var_os("PATH")
            .and_then(|path| xade_core::proc::find_program(std::env::split_paths(&path), "bash"))
            .unwrap_or_else(|| PathBuf::from("sh"));
        let mut cmd = Command::new(bash);
        cmd.arg("-c").arg(command);
        cmd
    }
    #[cfg(windows)]
    {
        if let Some(bash) = xade_tools::local_bash() {
            let mut cmd = Command::new(bash);
            cmd.arg("-c").arg(command);
            cmd
        } else {
            use std::os::windows::process::CommandExt;
            let mut cmd = Command::new("cmd");
            cmd.raw_arg(format!("/S /C \"{command}\""));
            cmd
        }
    }
}

fn run_shell(
    cwd: &Path,
    command: &str,
    cancel: &AtomicBool,
    pid: &AtomicU32,
) -> Result<(Option<i32>, String, bool), LocalCheckFailure> {
    let mut cmd = shell_command(command);
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .lead_group()
        .die_with_parent();
    let mut child = {
        let _guard = xade_core::proc::spawn_guard();
        cmd.spawn()
            .map_err(|error| LocalCheckFailure::Spawn(error.to_string()))?
    };
    let group_pid = child.id();
    pid.store(group_pid, Ordering::SeqCst);
    xade_core::proc::kill_on_exit(&child);
    let tail = Arc::new(Mutex::new(OutputTail::default()));
    let out = child
        .stdout
        .take()
        .map(|pipe| drain(pipe, Arc::clone(&tail)));
    let err = child
        .stderr
        .take()
        .map(|pipe| drain(pipe, Arc::clone(&tail)));
    let mut wait_error = None;
    let mut cancelled = false;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            kill_tree(&mut child, pid);
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                pid.store(0, Ordering::SeqCst);
                break Some(status);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(error) => {
                wait_error = Some(error.to_string());
                kill_tree(&mut child, pid);
                break None;
            }
        }
    };
    // A leftover background child holding stdout must not keep the readers waiting.
    xade_core::proc::kill_group(group_pid, true);
    if let Some(handle) = out {
        let _ = handle.join();
    }
    if let Some(handle) = err {
        let _ = handle.join();
    }
    if cancelled {
        return Err(LocalCheckFailure::Cancelled);
    }
    if let Some(error) = wait_error {
        return Err(LocalCheckFailure::Wait(error));
    }
    let Some(status) = status else {
        return Err(LocalCheckFailure::Wait(
            "the child exited without a status".into(),
        ));
    };
    let exit_code = exit_code_of(status);
    if let Some(code @ (126 | 127)) = exit_code {
        return Err(LocalCheckFailure::ExitCode(code));
    }
    let (output, cut) = {
        let mut tail = tail.lock().unwrap_or_else(|e| e.into_inner());
        tail.take()
    };
    Ok((exit_code, output, cut))
}

fn kill_tree(child: &mut std::process::Child, pid: &AtomicU32) {
    xade_core::proc::kill_group(child.id(), true);
    let _ = child.kill();
    let _ = child.wait();
    pid.store(0, Ordering::SeqCst);
}

fn exit_code_of(status: std::process::ExitStatus) -> Option<i32> {
    if let Some(code) = status.code() {
        return Some(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return Some(128 + signal);
        }
    }
    None
}

fn capped_output(output: String) -> (String, bool) {
    if output.len() <= OUTPUT_CAP {
        return (output, false);
    }
    let start = output.len() - OUTPUT_CAP;
    (
        String::from_utf8_lossy(&output.as_bytes()[start..]).into_owned(),
        true,
    )
}

fn drain(
    pipe: impl Read + Send + 'static,
    tail: Arc<Mutex<OutputTail>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut pipe = pipe;
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    tail.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(&chunk[..n]);
                }
            }
        }
    })
}

#[derive(Default)]
struct OutputTail {
    buf: VecDeque<u8>,
    dropped: bool,
}

impl OutputTail {
    fn push(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if bytes.len() >= OUTPUT_CAP {
            if bytes.len() > OUTPUT_CAP || !self.buf.is_empty() {
                self.dropped = true;
            }
            self.buf.clear();
            let start = bytes.len().saturating_sub(OUTPUT_CAP);
            self.buf.extend(&bytes[start..]);
            return;
        }
        if self.buf.len() + bytes.len() > OUTPUT_CAP {
            self.dropped = true;
            let excess = self.buf.len() + bytes.len() - OUTPUT_CAP;
            for _ in 0..excess {
                self.buf.pop_front();
            }
        }
        self.buf.extend(bytes);
    }

    fn take(&mut self) -> (String, bool) {
        let bytes: Vec<u8> = self.buf.drain(..).collect();
        (String::from_utf8_lossy(&bytes).into_owned(), self.dropped)
    }
}

impl App {
    /// Reads a session's stored local check runs off the UI thread.
    pub(crate) fn load_local_check_runs(&self, id: SessionId) {
        let (reader, bridge) = (self.reader.clone(), self.bridge.clone());
        self.rt.spawn(async move {
            match reader.check_runs(id).await {
                Ok(runs) => bridge.send(UiMsg::LocalCheckRuns { session: id, runs }),
                Err(error) => tracing::warn!(error = %error, "could not read local check runs"),
            }
        });
    }

    /// Cancels every running local check, for app exit.
    pub(crate) fn cancel_local_checks(&mut self) {
        for vm in self.sessions.values_mut() {
            vm.cancel_local_check();
        }
    }

    pub(super) fn on_local_check_runs(&mut self, session: SessionId, runs: Vec<LocalCheckRun>) {
        let multi = {
            let Some(vm) = self.sessions.get_mut(&session) else {
                return;
            };
            vm.has_tree_print |= runs.iter().any(|run| run.tree_print.is_some());
            vm.local_check_runs = runs;
            vm.result_cards = Default::default();
            vm.session.multi_session_id
        };
        if let Some(mid) = multi {
            if let Some(mvm) = self.multi_sessions.get_mut(&mid) {
                mvm.feed.invalidate();
            }
        }
    }

    /// Refreshes git and open editors after a local check, which may have changed files.
    fn refresh_after_local_check(&mut self, session: SessionId) {
        let Some(vm) = self.sessions.get(&session) else {
            return;
        };
        let (dir, active_repo) = (vm.cwd.clone(), vm.active_repo.clone());
        let cwd_is_repo = matches!(
            self.git.get(&dir),
            Some(xade_runtime::git::GitState::Repo { .. })
        );
        match active_repo {
            Some(repo) if repo != dir => {
                self.refresh_git(repo);
                if cwd_is_repo {
                    self.refresh_git(dir);
                }
            }
            _ => self.refresh_git(dir),
        }
        self.request_editor_check();
    }

    pub(super) fn on_local_check_done(
        &mut self,
        session: SessionId,
        id: String,
        report: LocalCheckReport,
    ) {
        // Even a cancelled run or a dropped stale completion may have written files.
        self.refresh_after_local_check(session);
        let Some(running) = ({
            let Some(vm) = self.sessions.get_mut(&session) else {
                return;
            };
            if vm
                .local_check
                .as_ref()
                .is_none_or(|running| running.id != id)
            {
                return;
            }
            vm.local_check.take()
        }) else {
            return;
        };
        let (cwd, workspace_id) = {
            let Some(vm) = self.sessions.get(&session) else {
                return;
            };
            (vm.cwd.clone(), vm.session.workspace_id)
        };
        let root = super::workspace_root_for(&self.home.workspaces, workspace_id, &cwd);
        if report.take_prints
            && (matches!(report.before, Err(PrintError::TimedOut))
                || matches!(report.after, Err(PrintError::TimedOut)))
        {
            self.note_tree_print_timeout(root.clone());
        }
        let after_print = if report.take_prints {
            report.after.ok()
        } else {
            None
        };
        if let Some(print) = after_print {
            self.merge_workspace_edit(
                root.clone(),
                LastEdit {
                    tree: Some((print, report.after_at)),
                    ..Default::default()
                },
            );
        }
        match report.outcome {
            Ok(mut run) => {
                if report.take_prints {
                    if let (Some(started_at), Ok(before), Some(after)) =
                        (report.started_at, report.before, after_print)
                    {
                        let edited_after_start = self
                            .workspace_last_edit
                            .get(&root)
                            .and_then(|edit| edit.newest())
                            .is_some_and(|at| at > started_at);
                        if before.files == after.files && !edited_after_start {
                            run.tree_print = Some(after.to_text());
                        }
                    }
                }
                if let Err(error) = self.writer.send(WriteOp::SaveCheckRun(run.clone())) {
                    tracing::error!(error = %error, "could not save local check run");
                }
                let multi = {
                    let Some(vm) = self.sessions.get_mut(&session) else {
                        return;
                    };
                    upsert_local_run(&mut vm.local_check_runs, run.clone());
                    vm.result_cards = Default::default();
                    vm.has_tree_print |= run.tree_print.is_some();
                    if running.was_failed && xade_proof::local_run_inconclusive(&run) {
                        let t = &crate::i18n::t().app;
                        vm.attach_note = Some((
                            (t.local_check_no_verdict)(&running.name),
                            std::time::Instant::now(),
                        ));
                    }
                    vm.session.multi_session_id
                };
                if let Some(mid) = multi {
                    if let Some(mvm) = self.multi_sessions.get_mut(&mid) {
                        mvm.feed.invalidate();
                    }
                }
            }
            Err(LocalCheckFailure::Cancelled) => {}
            Err(failure) => {
                let Some(vm) = self.sessions.get_mut(&session) else {
                    return;
                };
                let t = &crate::i18n::t().app;
                vm.error = Some(match failure {
                    LocalCheckFailure::BadCwd(path) => {
                        (t.local_check_bad_cwd)(&path.display().to_string())
                    }
                    LocalCheckFailure::Spawn(error) | LocalCheckFailure::Wait(error) => {
                        (t.local_check_start_failed)(&error)
                    }
                    LocalCheckFailure::ExitCode(code) => (t.local_check_exit_cannot_run)(code),
                    LocalCheckFailure::Cancelled => return,
                });
            }
        }
    }
}

fn upsert_local_run(runs: &mut Vec<LocalCheckRun>, run: LocalCheckRun) {
    if let Some(existing) = runs
        .iter_mut()
        .find(|old| old.session_id == run.session_id && old.command == run.command)
    {
        *existing = run;
    } else {
        runs.push(run);
    }
    runs.sort_by_key(|old| old.started_at);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn run(dir: &Path, command: &str) -> LocalCheckReport {
        execute(
            SessionId::new(),
            "run-1",
            dir,
            command,
            true,
            &AtomicBool::new(false),
            &AtomicU32::new(0),
        )
    }

    #[test]
    fn only_a_plain_xade_check_command_runs_in_process() {
        assert_eq!(
            in_process_xade_check("xade check README.md 'clean file.md'"),
            Some(vec![
                "xade".into(),
                "check".into(),
                "README.md".into(),
                "clean file.md".into()
            ])
        );
        for command in [
            "xade check",
            "xade check *.md",
            "xade check docs/[ab].md",
            "xade check ~/x.md",
            "xade check $FILE",
            "xade check `pwd`/x.md",
            "xade check a.md | tail",
            "xade check a.md > out",
            "FOO=1 xade check a.md",
            "bash -lc 'xade check a.md'",
            "xade fmt --check a.md",
        ] {
            assert_eq!(in_process_xade_check(command), None, "{command}");
        }
    }

    #[test]
    fn a_missing_working_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone");
        let report = run(&missing, "echo hi");
        assert_eq!(report.outcome, Err(LocalCheckFailure::BadCwd(missing)));
    }

    #[cfg(unix)]
    #[test]
    fn exit_zero_and_nonzero_capture_output_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let ok = run(dir.path(), "printf 'hello'; printf 'err' >&2; exit 0");
        let ok = ok.outcome.unwrap();
        assert_eq!(ok.exit_code, Some(0));
        assert!(ok.output.contains("hello") && ok.output.contains("err"));
        assert!(!ok.output_cut);

        let failed = run(dir.path(), "printf 'bad'; exit 7").outcome.unwrap();
        assert_eq!(failed.exit_code, Some(7));
        assert_eq!(failed.output, "bad");
        assert!(!failed.output_cut);
    }

    #[cfg(unix)]
    #[test]
    fn exit_126_and_127_fail_the_run_instead_of_storing_it() {
        let dir = tempfile::tempdir().unwrap();
        let missing = run(dir.path(), "exit 127");
        assert_eq!(missing.outcome, Err(LocalCheckFailure::ExitCode(127)));
        let denied = run(dir.path(), "exit 126");
        assert_eq!(denied.outcome, Err(LocalCheckFailure::ExitCode(126)));
    }

    #[cfg(unix)]
    #[test]
    fn output_past_the_cap_keeps_the_tail_and_marks_it_cut() {
        let dir = tempfile::tempdir().unwrap();
        let report = run(
            dir.path(),
            "head -c 300000 /dev/zero | tr '\\0' x; printf END",
        );
        let run = report.outcome.unwrap();
        assert_eq!(run.exit_code, Some(0));
        assert!(run.output_cut);
        assert_eq!(run.output.len(), OUTPUT_CAP);
        assert!(run.output.ends_with("END"));
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_daemon_holding_stdout_does_not_hang_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("daemon.pid");
        let started = std::time::Instant::now();
        let report = run(
            dir.path(),
            &format!("sleep 30 & echo $! > '{}'; exit 0", pid_file.display()),
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(report.outcome.unwrap().exit_code, Some(0));
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while xade_core::proc::pid_alive(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the background daemon survived the group kill"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_kills_grandchildren_promptly() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let command = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_thread = Arc::clone(&cancel);
        let shared_pid = Arc::new(AtomicU32::new(0));
        let pid_thread = Arc::clone(&shared_pid);
        let cwd = dir.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let report = execute(
                SessionId::new(),
                "cancel-1",
                &cwd,
                &command,
                true,
                &cancel_thread,
                &pid_thread,
            );
            let _ = tx.send(report);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !pid_file.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the grandchild never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let started = std::time::Instant::now();
        cancel.store(true, Ordering::Relaxed);
        let report = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("cancel finished promptly");
        let _ = handle.join();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(report.outcome, Err(LocalCheckFailure::Cancelled));
        assert_eq!(
            shared_pid.load(Ordering::SeqCst),
            0,
            "the reaped pid is cleared"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while xade_core::proc::pid_alive(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the grandchild survived cancellation"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_exit_path_kills_a_grandchild_without_waiting_for_the_runner_poll() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            &format!("sleep 30 & echo $! > '{}'; wait", pid_file.display()),
        ])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .lead_group();
        let mut child = cmd.spawn().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !pid_file.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the grandchild never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let grandchild: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let running = RunningLocalCheck {
            id: "exit-1".into(),
            name: "tests".into(),
            command: "sleep 30".into(),
            cancel: Arc::new(AtomicBool::new(false)),
            pid: Arc::new(AtomicU32::new(child.id())),
            was_failed: false,
        };
        running.cancel_now();
        assert!(running.cancel.load(Ordering::Relaxed));
        let _ = child.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while xade_core::proc::pid_alive(grandchild) {
            assert!(
                std::time::Instant::now() < deadline,
                "the exit path did not kill the grandchild"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_run_skips_the_after_print() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let cancel = AtomicBool::new(true);
        let report = execute(
            SessionId::new(),
            "skip-after",
            dir.path(),
            "true",
            true,
            &cancel,
            &AtomicU32::new(0),
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(report.outcome, Err(LocalCheckFailure::Cancelled));
        assert!(report.after.is_err());
    }

    #[test]
    fn no_prints_are_taken_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let report = execute(
            SessionId::new(),
            "no-prints",
            dir.path(),
            "echo hi",
            false,
            &AtomicBool::new(false),
            &AtomicU32::new(0),
        );
        assert!(!report.take_prints);
        assert!(report.before.is_err() && report.after.is_err());
        assert_eq!(report.outcome.unwrap().exit_code, Some(0));
    }
}
