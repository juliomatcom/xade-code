//! Local check reruns: run a check command in the session folder on a dedicated thread, keep the
//! last 256 KB of output, and store the result only on the UI thread after its run is still ours.

#[cfg(unix)]
use std::collections::HashSet;
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(unix)]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use time::OffsetDateTime;
use xade_core::proc::LeadGroup;
use xade_core::{LocalCheckRun, SessionId, SessionStatus};
use xade_proof::{CheckDir, PrintError, TreePrint};

use super::{App, Bridge, LastEdit, SessionVm, UiMsg, WriteOp};

/// The most output kept from a local check, from its end.
pub const OUTPUT_CAP: usize = 256 * 1024;

/// Why a local check produced no stored run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalCheckFailure {
    Cancelled,
    BadCwd(PathBuf),
    Spawn(String),
    ExitCode { code: i32, detail: Option<String> },
    Wait(String),
}

/// A local check that could not be started or run, shown on its card while the app is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCheckError {
    pub name: String,
    pub message: String,
    pub prompt: Option<String>,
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
    /// Cancels the local check of this session, if one runs, and any checks queued after it: the
    /// late done message is dropped.
    pub fn cancel_local_check(&mut self) {
        self.run_all = None;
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

/// The current-thread runtime local checks use for tree prints and git branch lookups.
pub(super) type LocalRuntime = Result<tokio::runtime::Runtime, std::io::Error>;

pub(super) fn build_runtime() -> LocalRuntime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

pub(super) fn tree_print_with(runtime: &LocalRuntime, cwd: &Path) -> Result<TreePrint, PrintError> {
    match runtime {
        Ok(runtime) => runtime.block_on(xade_proof::tree_print(cwd)),
        Err(_) => Err(PrintError::Unsupported),
    }
}

pub(super) fn branch_with(runtime: &LocalRuntime, cwd: &Path, target: &Path) -> Option<String> {
    match runtime {
        Ok(runtime) => runtime.block_on(xade_runtime::git::branch_for_dir(cwd, target)),
        Err(_) => None,
    }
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
    execute_impl(session_id, id, cwd, command, take_prints, cancel, pid, None)
}

/// Runs one local check; `path_override` skips the Unix PATH probe for unit tests.
#[allow(clippy::too_many_arguments)]
fn execute_impl(
    session_id: SessionId,
    id: &str,
    cwd: &Path,
    command: &str,
    take_prints: bool,
    cancel: &AtomicBool,
    pid: &AtomicU32,
    path_override: Option<&OsStr>,
) -> LocalCheckReport {
    let now = OffsetDateTime::now_utc();
    let target = match xade_proof::command_dir(command, cwd) {
        CheckDir::Known(path) => path,
        CheckDir::Unknown => {
            let unresolved = xade_proof::unresolved_cd_text(command, cwd)
                .map(PathBuf::from)
                .unwrap_or_else(|| cwd.to_path_buf());
            return LocalCheckReport {
                take_prints: false,
                started_at: None,
                before: Err(PrintError::Unsupported),
                after: Err(PrintError::Unsupported),
                after_at: now,
                outcome: Err(LocalCheckFailure::BadCwd(unresolved)),
            };
        }
    };
    let foreign = xade_proof::is_foreign_dir(&CheckDir::Known(target.clone()), cwd);
    if !target.is_dir() {
        return LocalCheckReport {
            take_prints: false,
            started_at: None,
            before: Err(PrintError::Unsupported),
            after: Err(PrintError::Unsupported),
            after_at: now,
            outcome: Err(LocalCheckFailure::BadCwd(target)),
        };
    }
    // Foreign folders have no workspace tree print to track; run them without one.
    let take_prints = take_prints && !foreign;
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
    let runtime = build_runtime();
    let in_process = in_process_xade_check(command);
    #[cfg(unix)]
    let path: Option<OsString> = if in_process.is_none() && path_override.is_none() {
        match resolve_path(cancel, pid) {
            Some(path) => Some(path),
            None => {
                return LocalCheckReport {
                    take_prints,
                    started_at: None,
                    before: Err(PrintError::Unsupported),
                    after: Err(PrintError::Unsupported),
                    after_at: OffsetDateTime::now_utc(),
                    outcome: Err(LocalCheckFailure::Cancelled),
                };
            }
        }
    } else {
        path_override.map(OsString::from)
    };
    #[cfg(not(unix))]
    let path: Option<OsString> = {
        let _ = path_override;
        None
    };
    let before = if take_prints {
        tree_print_with(&runtime, cwd)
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
    let mut outcome = if let Some(tokens) = in_process {
        let args: Vec<OsString> = tokens[2..].iter().map(OsString::from).collect();
        let result = match &runtime {
            Ok(runtime) => {
                let check_cwd = target.clone();
                runtime.block_on(async move {
                    tokio::task::spawn_blocking(move || xade_tools::cli::check(&check_cwd, &args))
                        .await
                })
            }
            Err(_) => Ok(xade_tools::cli::check(&target, &args)),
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
                        Err(LocalCheckFailure::ExitCode {
                            code: result.code,
                            detail: last_line_detail(&output),
                        })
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
                            branch: None,
                        })
                    }
                }
                Err(error) => Err(LocalCheckFailure::Spawn(error.to_string())),
            }
        }
    } else {
        let shell_cwd = if cfg!(windows) && foreign {
            target.as_path()
        } else {
            cwd
        };
        match run_shell(shell_cwd, command, cancel, pid, path.as_deref()) {
            Ok((exit_code, output, output_cut)) => Ok(LocalCheckRun {
                id: id.to_string(),
                session_id,
                command: command.to_string(),
                exit_code,
                output,
                started_at,
                ended_at: OffsetDateTime::now_utc(),
                tree_print: None,
                output_cut,
                branch: None,
            }),
            Err(failure) => Err(failure),
        }
    };
    let after_at = OffsetDateTime::now_utc();
    let cancelled =
        cancel.load(Ordering::Relaxed) || matches!(outcome, Err(LocalCheckFailure::Cancelled));
    if !cancelled {
        if let Ok(run) = &mut outcome {
            run.branch = branch_with(&runtime, cwd, &target);
        }
    }
    let after = if take_prints && !cancelled {
        tree_print_with(&runtime, cwd)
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

fn last_line_detail(output: &str) -> Option<String> {
    let line = output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(line.chars().take(200).collect())
}

#[cfg(unix)]
const PROBE_BUDGET: Duration = Duration::from_secs(5);
#[cfg(unix)]
const PATH_BEGIN: &str = "__XADE_PATH_BEGIN__";
#[cfg(unix)]
const PATH_END: &str = "__XADE_PATH_END__";
#[cfg(unix)]
const PROBE_SCRIPT: &str =
    "printf '\\n__XADE_PATH_BEGIN__\\n'; printenv PATH; printf '\\n__XADE_PATH_END__\\n'";
#[cfg(unix)]
static PROBED_PATH: OnceLock<Option<OsString>> = OnceLock::new();

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum ProbeOutcome {
    Found(OsString),
    Failed,
    Cancelled,
}

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum ProbeAttempt {
    Found(OsString),
    NoMarkers,
    SpawnFailed,
    TimedOut,
    Cancelled,
}

/// Resolves the PATH local checks use, probing the login shell once per process. `None` means
/// the probe was cancelled and nothing is cached.
#[cfg(unix)]
fn resolve_path(cancel: &AtomicBool, pid: &AtomicU32) -> Option<OsString> {
    let existing = std::env::var_os("PATH");
    let probed = if let Some(cached) = PROBED_PATH.get() {
        cached.clone()
    } else {
        let chosen = match probe_path(cancel, pid) {
            ProbeOutcome::Cancelled => return None,
            ProbeOutcome::Found(path) => Some(path),
            ProbeOutcome::Failed => None,
        };
        let _ = PROBED_PATH.set(chosen.clone());
        PROBED_PATH.get().cloned().unwrap_or(chosen)
    };
    Some(merge_paths(existing.as_deref(), probed.as_deref()))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(unix)]
fn probe_shell() -> PathBuf {
    if let Some(shell) = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()) {
        let path = PathBuf::from(shell);
        if is_executable(&path) {
            return path;
        }
    }
    if cfg!(target_os = "macos") {
        PathBuf::from("/bin/zsh")
    } else {
        PathBuf::from("/bin/sh")
    }
}

#[cfg(unix)]
fn probe_path(cancel: &AtomicBool, pid: &AtomicU32) -> ProbeOutcome {
    probe_with_shell(&probe_shell(), cancel, pid, PROBE_BUDGET)
}

#[cfg(unix)]
fn probe_with_shell(
    shell: &Path,
    cancel: &AtomicBool,
    pid: &AtomicU32,
    budget: Duration,
) -> ProbeOutcome {
    let deadline = Instant::now() + budget;
    let attempts: [&[&str]; 2] = [
        &["-i", "-l", "-c", PROBE_SCRIPT],
        &["-l", "-c", PROBE_SCRIPT],
    ];
    for args in attempts {
        if cancel.load(Ordering::Relaxed) {
            return ProbeOutcome::Cancelled;
        }
        if Instant::now() >= deadline {
            break;
        }
        match run_probe_attempt(shell, args, cancel, pid, deadline) {
            ProbeAttempt::Found(path) => return ProbeOutcome::Found(path),
            ProbeAttempt::Cancelled => return ProbeOutcome::Cancelled,
            ProbeAttempt::NoMarkers | ProbeAttempt::SpawnFailed | ProbeAttempt::TimedOut => {}
        }
    }
    if cancel.load(Ordering::Relaxed) {
        ProbeOutcome::Cancelled
    } else {
        ProbeOutcome::Failed
    }
}

#[cfg(unix)]
fn run_probe_attempt(
    shell: &Path,
    args: &[&str],
    cancel: &AtomicBool,
    pid: &AtomicU32,
    deadline: Instant,
) -> ProbeAttempt {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let mut cmd = Command::new(shell);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("TERM", "dumb")
        .die_with_parent();
    // A session of its own has no terminal, so a profile asking on `/dev/tty` gets no answer
    // instead of stopping, and it leads the group `kill_group` hits.
    // SAFETY: the closure runs between fork and exec and only calls `setsid`.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = {
        let _guard = xade_core::proc::spawn_guard();
        match cmd.spawn() {
            Ok(child) => child,
            Err(_) => return ProbeAttempt::SpawnFailed,
        }
    };
    let child_pid = child.id();
    pid.store(child_pid, Ordering::SeqCst);
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.wait();
        pid.store(0, Ordering::SeqCst);
        return ProbeAttempt::SpawnFailed;
    };
    let fd = stdout.as_raw_fd();
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let outcome = loop {
        if cancel.load(Ordering::Relaxed) {
            break ProbeAttempt::Cancelled;
        }
        let now = Instant::now();
        if now >= deadline {
            break ProbeAttempt::TimedOut;
        }
        let wait = (deadline - now).min(Duration::from_millis(20));
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid pollfd for this call and the timeout is a small integer.
        let ready = unsafe { libc::poll(&mut pfd, 1, wait.as_millis().max(1) as i32) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break ProbeAttempt::NoMarkers;
        }
        if ready == 0 {
            continue;
        }
        if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            match stdout.read(&mut buf) {
                Ok(0) => break ProbeAttempt::NoMarkers,
                Ok(n) => {
                    out.extend_from_slice(&buf[..n]);
                    if let Some(path) = extract_probe_path(&out) {
                        break ProbeAttempt::Found(path);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break ProbeAttempt::NoMarkers,
            }
        }
    };
    xade_core::proc::kill_group(child_pid, true);
    let _ = child.kill();
    let _ = child.wait();
    pid.store(0, Ordering::SeqCst);
    outcome
}

#[cfg(unix)]
fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

/// The PATH between the last BEGIN and END markers; `None` when either marker is missing.
#[cfg(unix)]
fn extract_probe_path(output: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    let begin = rfind_bytes(output, PATH_BEGIN.as_bytes())? + PATH_BEGIN.len();
    let rest = &output[begin..];
    let end = rfind_bytes(rest, PATH_END.as_bytes())?;
    let mut value = &rest[..end];
    while value.first().is_some_and(u8::is_ascii_whitespace) {
        value = &value[1..];
    }
    while value.last().is_some_and(u8::is_ascii_whitespace) {
        value = &value[..value.len() - 1];
    }
    Some(OsString::from_vec(value.to_vec()))
}

#[cfg(unix)]
fn fallback_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = xade_core::proc::home_dir() {
        dirs.push(home.join(".cargo/bin"));
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".local/share/mise/shims"));
    }
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/opt/homebrew/sbin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs
}

/// Merges the app's PATH with the login shell's. A launcher start whose existing PATH entries
/// are all in the probed PATH takes the probed order; a terminal start keeps its own entries
/// first; standard fallback folders come last. Empty and relative probed entries are dropped.
#[cfg(unix)]
fn merge_paths(existing: Option<&OsStr>, probed: Option<&OsStr>) -> OsString {
    let existing_entries: Vec<PathBuf> = existing
        .map(|path| {
            std::env::split_paths(path)
                .filter(|entry| !entry.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();
    let probed_entries: Vec<PathBuf> = probed
        .map(|path| {
            std::env::split_paths(path)
                .filter(|entry| !entry.as_os_str().is_empty() && entry.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    let probed_set: HashSet<&PathBuf> = probed_entries.iter().collect();
    let bare = existing_entries
        .iter()
        .all(|entry| probed_set.contains(entry));
    let mut merged = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |entry: PathBuf| {
        if seen.insert(entry.clone()) {
            merged.push(entry);
        }
    };
    if bare {
        for entry in &probed_entries {
            push(entry.clone());
        }
        for entry in &existing_entries {
            push(entry.clone());
        }
    } else {
        for entry in &existing_entries {
            push(entry.clone());
        }
        for entry in &probed_entries {
            push(entry.clone());
        }
    }
    for entry in fallback_dirs() {
        push(entry);
    }
    std::env::join_paths(merged).unwrap_or_default()
}

fn shell_command(command: &str, path: Option<&OsStr>) -> Command {
    #[cfg(unix)]
    {
        let env_path = std::env::var_os("PATH");
        let search_path = path.or(env_path.as_deref());
        let shell = search_path
            .and_then(|value| xade_core::proc::find_program(std::env::split_paths(value), "bash"))
            .unwrap_or_else(|| PathBuf::from("/bin/sh"));
        let mut cmd = Command::new(shell);
        cmd.arg("-c").arg(command);
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        cmd
    }
    #[cfg(windows)]
    {
        let _ = path;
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
    path: Option<&OsStr>,
) -> Result<(Option<i32>, String, bool), LocalCheckFailure> {
    let mut cmd = shell_command(command, path);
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
    let (output, cut) = {
        let mut tail = tail.lock().unwrap_or_else(|e| e.into_inner());
        tail.take()
    };
    if let Some(code @ (126 | 127)) = exit_code {
        return Err(LocalCheckFailure::ExitCode {
            code,
            detail: last_line_detail(&output),
        });
    }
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

pub(super) fn capped_output(output: String) -> (String, bool) {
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

    /// Starts the next check of a "run all", or ends it: when none is left or a turn started.
    fn run_next_check(&mut self, session: SessionId, root: &Path) {
        let take_prints = !self.tree_print_timed_out(root);
        let bridge = self.bridge.clone();
        let Some(vm) = self.sessions.get_mut(&session) else {
            return;
        };
        let busy = matches!(
            vm.status,
            SessionStatus::Streaming | SessionStatus::NeedsApproval
        ) || !vm.running_checks.is_empty();
        let next = vm
            .run_all
            .as_mut()
            .filter(|_| !busy)
            .and_then(VecDeque::pop_front);
        match next {
            Some(request) => {
                let take_prints = take_prints && vm.cwd == root;
                vm.local_check = Some(start(bridge, session, vm.cwd.clone(), take_prints, request));
            }
            None => vm.run_all = None,
        }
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
        let root = {
            let Some(vm) = self.sessions.get(&session) else {
                return;
            };
            super::check_root(&self.home.workspaces, vm)
        };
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
                let message_and_prompt = match failure {
                    LocalCheckFailure::BadCwd(path) => {
                        ((t.local_check_bad_cwd)(&path.display().to_string()), None)
                    }
                    LocalCheckFailure::Spawn(error) | LocalCheckFailure::Wait(error) => (
                        (t.local_check_start_failed)(&running.name, &error),
                        Some(crate::chat::checks::run_check_prompt(
                            &running.name,
                            &running.command,
                        )),
                    ),
                    LocalCheckFailure::ExitCode { code, detail } => {
                        let message = match detail {
                            Some(detail) => (t.local_check_exit_detail)(&running.name, &detail),
                            None => (t.local_check_exit_cannot_run)(&running.name, code),
                        };
                        (
                            message,
                            Some(crate::chat::checks::run_check_prompt(
                                &running.name,
                                &running.command,
                            )),
                        )
                    }
                    LocalCheckFailure::Cancelled => return,
                };
                let (message, prompt) = message_and_prompt;
                vm.local_check_error = Some(LocalCheckError {
                    name: running.name.clone(),
                    message,
                    prompt,
                });
            }
        }
        self.run_next_check(session, &root);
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

    fn test_path() -> Option<&'static OsStr> {
        #[cfg(unix)]
        {
            Some(OsStr::new("/usr/bin:/bin"))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn run(dir: &Path, command: &str) -> LocalCheckReport {
        execute_impl(
            SessionId::new(),
            "run-1",
            dir,
            command,
            true,
            &AtomicBool::new(false),
            &AtomicU32::new(0),
            test_path(),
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

    #[test]
    fn an_unknown_folder_reports_the_unresolved_cd_text() {
        let dir = tempfile::tempdir().unwrap();
        let report = run(dir.path(), "cd $MISSING_DIR && echo hi");
        assert_eq!(
            report.outcome,
            Err(LocalCheckFailure::BadCwd(PathBuf::from("$MISSING_DIR")))
        );
        assert!(!report.take_prints);
    }

    #[test]
    fn a_foreign_missing_folder_is_bad_cwd_and_prints_no_tree() {
        let temp = tempfile::tempdir().unwrap();
        let session = temp.path().join("session");
        let missing = temp.path().join("gone");
        std::fs::create_dir_all(&session).unwrap();
        let command = format!("cd \"{}\" && echo hi", missing.display());
        let report = run(&session, &command);
        assert_eq!(report.outcome, Err(LocalCheckFailure::BadCwd(missing)));
        assert!(report.started_at.is_none());
        assert!(!report.take_prints);
        assert!(report.before.is_err() && report.after.is_err());
    }

    #[test]
    fn a_foreign_existing_folder_runs_without_tree_prints() {
        let temp = tempfile::tempdir().unwrap();
        let session = temp.path().join("session");
        let foreign = temp.path().join("other");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();
        let command = format!("cd \"{}\" && printf hi", foreign.display());
        let report = run(&session, &command);
        assert!(!report.take_prints, "foreign runs skip tree prints");
        assert!(report.before.is_err() && report.after.is_err());
        let run = report.outcome.unwrap();
        assert_eq!(run.exit_code, Some(0));
        assert!(run.output.contains("hi"));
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
        assert_eq!(
            missing.outcome,
            Err(LocalCheckFailure::ExitCode {
                code: 127,
                detail: None
            })
        );
        let denied = run(dir.path(), "exit 126");
        assert_eq!(
            denied.outcome,
            Err(LocalCheckFailure::ExitCode {
                code: 126,
                detail: None
            })
        );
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
            let report = execute_impl(
                SessionId::new(),
                "cancel-1",
                &cwd,
                &command,
                true,
                &cancel_thread,
                &pid_thread,
                test_path(),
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
        let report = execute_impl(
            SessionId::new(),
            "skip-after",
            dir.path(),
            "true",
            true,
            &cancel,
            &AtomicU32::new(0),
            test_path(),
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(report.outcome, Err(LocalCheckFailure::Cancelled));
        assert!(report.after.is_err());
    }

    #[test]
    fn no_prints_are_taken_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let report = execute_impl(
            SessionId::new(),
            "no-prints",
            dir.path(),
            "echo hi",
            false,
            &AtomicBool::new(false),
            &AtomicU32::new(0),
            test_path(),
        );
        assert!(!report.take_prints);
        assert!(report.before.is_err() && report.after.is_err());
        assert_eq!(report.outcome.unwrap().exit_code, Some(0));
    }

    #[cfg(unix)]
    fn split(value: &OsStr) -> Vec<PathBuf> {
        std::env::split_paths(value).collect()
    }

    #[cfg(unix)]
    #[test]
    fn merge_paths_prefers_probed_order_for_bare_launch_and_existing_for_terminal_launch() {
        let existing = OsStr::new("/usr/bin:/bin");
        let probed = OsStr::new("/opt/bin:/usr/bin:/bin");
        let bare = merge_paths(Some(existing), Some(probed));
        let entries = split(&bare);
        assert_eq!(
            &entries[..3],
            &[
                PathBuf::from("/opt/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin")
            ],
            "bare launch takes the probed order"
        );

        let existing = OsStr::new("/venv/bin:/usr/bin");
        let probed = OsStr::new("/usr/bin:/opt/bin");
        let terminal = merge_paths(Some(existing), Some(probed));
        let entries = split(&terminal);
        assert_eq!(
            &entries[..3],
            &[
                PathBuf::from("/venv/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/opt/bin")
            ],
            "terminal launch keeps extra existing entries first"
        );
    }

    #[cfg(unix)]
    #[test]
    fn merge_paths_dedups_drops_bad_entries_and_puts_fallbacks_last() {
        let existing = OsStr::new("/usr/bin");
        let probed = OsStr::new(":rel:/usr/bin:/usr/bin:/opt/bin");
        let merged = merge_paths(Some(existing), Some(probed));
        let entries = split(&merged);
        assert_eq!(entries.first(), Some(&PathBuf::from("/usr/bin")));
        assert_eq!(
            entries
                .iter()
                .filter(|entry| *entry == Path::new("/usr/bin"))
                .count(),
            1
        );
        assert!(entries.iter().any(|entry| entry == Path::new("/opt/bin")));
        assert!(!entries.iter().any(|entry| entry == Path::new("rel")));
        assert!(!entries.iter().any(|entry| entry.as_os_str().is_empty()));
        let fallbacks = fallback_dirs();
        assert_eq!(&entries[entries.len() - fallbacks.len()..], &fallbacks[..]);

        // A failed probe keeps the existing PATH and the fallbacks.
        let failed = merge_paths(Some(existing), None);
        let entries = split(&failed);
        assert_eq!(entries.first(), Some(&PathBuf::from("/usr/bin")));
        assert_eq!(&entries[entries.len() - fallbacks.len()..], &fallbacks[..]);
    }

    #[cfg(unix)]
    #[test]
    fn probe_output_keeps_the_last_markers_and_drops_noise() {
        let output = b"rc says hello\n\
            __XADE_PATH_BEGIN__\n/old\n__XADE_PATH_END__\n\
            noise\n\
            __XADE_PATH_BEGIN__\n/new/a:/new/b\n\n__XADE_PATH_END__\ntail";
        assert_eq!(
            extract_probe_path(output),
            Some(OsString::from("/new/a:/new/b"))
        );
        assert_eq!(
            extract_probe_path(b"__XADE_PATH_BEGIN__\n/no/end\n"),
            None,
            "missing END marker"
        );
        assert_eq!(extract_probe_path(b"no markers"), None);
    }

    #[cfg(unix)]
    fn fake_shell(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn fake_shell_probe_reads_path_and_falls_back_when_i_has_no_markers() {
        let dir = tempfile::tempdir().unwrap();
        let shell = fake_shell(
            dir.path(),
            "shell",
            r#"if [ "$1" = "-i" ]; then echo bad >&2; exit 1; fi
printf '\n__XADE_PATH_BEGIN__\n/opt/tool/bin:/usr/bin\n\n__XADE_PATH_END__\n'"#,
        );
        let cancel = AtomicBool::new(false);
        let pid = AtomicU32::new(0);
        assert_eq!(
            probe_with_shell(&shell, &cancel, &pid, Duration::from_secs(2)),
            ProbeOutcome::Found(OsString::from("/opt/tool/bin:/usr/bin"))
        );
        assert_eq!(pid.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[test]
    fn fake_shell_probe_times_out_a_hang_within_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let shell = fake_shell(dir.path(), "shell", "sleep 30");
        let cancel = AtomicBool::new(false);
        let pid = AtomicU32::new(0);
        let started = Instant::now();
        assert_eq!(
            probe_with_shell(&shell, &cancel, &pid, Duration::from_millis(150)),
            ProbeOutcome::Failed
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(pid.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[test]
    fn fake_shell_probe_cancels_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let shell = fake_shell(dir.path(), "shell", "sleep 30");
        let cancel = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let cancel_thread = Arc::clone(&cancel);
        let pid_thread = Arc::clone(&pid);
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let outcome =
                probe_with_shell(&shell, &cancel_thread, &pid_thread, Duration::from_secs(5));
            let _ = tx.send(outcome);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while pid.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the probe never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = Instant::now();
        cancel.store(true, Ordering::Relaxed);
        let outcome = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("the cancelled probe returned");
        let _ = handle.join();
        assert_eq!(outcome, ProbeOutcome::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(pid.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[test]
    fn fake_shell_probe_does_not_wait_for_a_background_child_holding_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let body = format!(
            "sleep 30 & echo $! > '{}'; printf '\n__XADE_PATH_BEGIN__\n/from/shell\n\n__XADE_PATH_END__\n'; exit 0",
            pid_file.display()
        );
        let shell = fake_shell(dir.path(), "shell", &body);
        let cancel = AtomicBool::new(false);
        let pid = AtomicU32::new(0);
        let started = Instant::now();
        assert_eq!(
            probe_with_shell(&shell, &cancel, &pid, Duration::from_secs(5)),
            ProbeOutcome::Found(OsString::from("/from/shell"))
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        let child: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while xade_core::proc::pid_alive(child) {
            assert!(Instant::now() < deadline, "the background child survived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_shell_uses_the_passed_path_and_reports_the_last_line_on_127() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let tool = bin.join("faketool");
        std::fs::write(&tool, "#!/bin/sh\necho fake-ran\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = bin.as_os_str();
        let (code, output, _) = run_shell(
            dir.path(),
            "faketool",
            &AtomicBool::new(false),
            &AtomicU32::new(0),
            Some(path),
        )
        .unwrap();
        assert_eq!(code, Some(0));
        assert!(output.contains("fake-ran"), "{output:?}");

        let failure = run_shell(
            dir.path(),
            "printf 'first\\n\\n   last error   \\n'; exit 127",
            &AtomicBool::new(false),
            &AtomicU32::new(0),
            Some(path),
        )
        .unwrap_err();
        assert_eq!(
            failure,
            LocalCheckFailure::ExitCode {
                code: 127,
                detail: Some("last error".into())
            }
        );

        let failure = run_shell(
            dir.path(),
            "printf '%0200d\\n' 0; exit 127",
            &AtomicBool::new(false),
            &AtomicU32::new(0),
            Some(path),
        )
        .unwrap_err();
        let LocalCheckFailure::ExitCode {
            code: 127,
            detail: Some(detail),
        } = failure
        else {
            panic!("not exit 127: {failure:?}");
        };
        assert_eq!(detail.chars().count(), 200);
    }

    #[test]
    fn a_local_run_records_the_folder_branch() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "init.defaultBranch=main",
                ])
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        if !git(&["init", "-q"]) {
            return;
        }
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        assert!(git(&["add", "a.txt"]));
        assert!(git(&["commit", "-q", "-m", "init"]));
        let report = run(dir.path(), "printf ok");
        let run = report.outcome.unwrap();
        assert_eq!(run.branch.as_deref(), Some("main"));
    }
}
