//! The few OS differences in how a vendor CLI child is started, killed and probed: process
//! groups and signals on Unix, creation flags and `taskkill` on Windows.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Starts the child as the leader of its own group (Unix) or process group without a console
/// window (Windows), so [`kill_group`] reaches everything it spawned.
pub trait LeadGroup {
    fn lead_group(&mut self) -> &mut Self;
    /// Hides the console window on Windows (no-op on Unix); use for short background commands.
    fn no_window(&mut self) -> &mut Self;
    /// Has the kernel kill the child when this process dies, so a crash or a kill of the app
    /// leaves nothing running. On Linux the signal follows the thread that spawns the child, so
    /// spawn from a thread that outlives it; Windows needs [`kill_on_exit`] after the spawn;
    /// elsewhere it does nothing.
    fn die_with_parent(&mut self) -> &mut Self;
}

impl LeadGroup for Command {
    fn lead_group(&mut self) -> &mut Self {
        #[cfg(unix)]
        {
            std::os::unix::process::CommandExt::process_group(self, 0);
        }
        #[cfg(windows)]
        {
            std::os::windows::process::CommandExt::creation_flags(self, win::NEW_GROUP_NO_WINDOW);
        }
        self
    }

    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            std::os::windows::process::CommandExt::creation_flags(self, win::CREATE_NO_WINDOW);
        }
        self
    }

    fn die_with_parent(&mut self) -> &mut Self {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: `getpid` is read before the fork; the closure runs between fork and exec and
            // only makes the async-signal-safe calls `prctl` and `getppid`.
            unsafe {
                let parent = libc::getpid();
                std::os::unix::process::CommandExt::pre_exec(self, move || {
                    if libc::prctl(
                        libc::PR_SET_PDEATHSIG,
                        libc::SIGKILL as libc::c_ulong,
                        0,
                        0,
                        0,
                    ) == -1
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    // The parent may have died before the signal was armed.
                    if libc::getppid() != parent {
                        return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                    }
                    Ok(())
                });
            }
        }
        self
    }
}

/// Serializes child spawns that open pipes. macOS creates a pipe and marks it close-on-exec in two
/// steps, so a fork on another thread between them hands the child a copy of the write end of
/// another child's stdin: that child never sees EOF while the stranger lives. Hold the guard
/// around `spawn()` for any child whose shutdown relies on closing its stdin.
pub fn spawn_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Makes `child` die with this process on Windows, by placing it in a job object that kills its
/// members when the last handle to it closes (which the system does when this process ends).
/// Does nothing elsewhere; see [`LeadGroup::die_with_parent`].
pub fn kill_on_exit(child: &std::process::Child) {
    #[cfg(windows)]
    win::kill_on_exit(child);
    #[cfg(not(windows))]
    let _ = child;
}

impl LeadGroup for tokio::process::Command {
    fn lead_group(&mut self) -> &mut Self {
        self.as_std_mut().lead_group();
        self
    }

    fn no_window(&mut self) -> &mut Self {
        self.as_std_mut().no_window();
        self
    }

    fn die_with_parent(&mut self) -> &mut Self {
        self.as_std_mut().die_with_parent();
        self
    }
}

/// `~/…` as the user wrote it, under their home folder; any other path as it is.
pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// The user's home folder: `$HOME`, or `%USERPROFILE%` on Windows where `$HOME` is rarely set.
pub fn home_dir() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    var("HOME")
        .or_else(|| cfg!(windows).then(|| var("USERPROFILE")).flatten())
        .map(PathBuf::from)
}

/// The first file named `name` in `dirs`; on Windows prefers `.exe`, `.cmd`, `.bat` before an
/// extensionless file (npm and VS Code place a Unix shell script next to the `.cmd` shim).
pub fn find_program<I>(dirs: I, name: &str) -> Option<PathBuf>
where
    I: IntoIterator,
    I::Item: AsRef<Path>,
{
    let names: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    dirs.into_iter().find_map(|dir| {
        names
            .iter()
            .map(|ext| dir.as_ref().join(format!("{name}{ext}")))
            .find(|p| p.is_file())
    })
}

/// Runs `binary --version` with a short deadline and returns its version string (without a leading
/// `v`), or `None` when it fails, times out or prints no version number.
pub fn cli_version(binary: &Path) -> Option<String> {
    const TIMEOUT: Duration = Duration::from_secs(3);
    const MAX_STDOUT: u64 = 4096;
    let mut child = Command::new(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .lead_group()
        .spawn()
        .ok()?;
    let pipe = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = pipe {
            let _ = p.take(MAX_STDOUT).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(15)),
            Ok(None) | Err(_) => {
                kill_group(child.id(), true);
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = reader.join().unwrap_or_default();
    status
        .filter(|st| st.success())
        .and_then(|_| parse_cli_version(&stdout))
}

/// Ends whatever this process still has running under it: every descendant's group gets SIGTERM,
/// then SIGKILL for what is left. The last step of quitting, after the orderly shutdown has had
/// its turn, so a CLI that ignored it — or the MCP servers and shells it started, which are its
/// children and not ours — cannot outlive the app. macOS hands such an orphan to launchd, which
/// then reports the app as running in the background.
///
/// `die_with_parent` covers a crash on Linux and Windows; macOS has no equivalent, and this is
/// what stands in for it on a normal quit. Safe to call more than once.
#[cfg(unix)]
pub fn kill_descendants() {
    let mut groups = descendants(std::process::id());
    if groups.is_empty() {
        return;
    }
    groups.sort_unstable();
    groups.dedup();
    for pid in &groups {
        kill_group(*pid, false);
    }
    // One short grace period for the whole tree, not one per child.
    std::thread::sleep(Duration::from_millis(200));
    for pid in &groups {
        kill_group(*pid, true);
    }
}

#[cfg(not(unix))]
pub fn kill_descendants() {}

/// Every process below `root`, deepest last. Read in one pass of the process table: a child
/// started with `lead_group` leads a group of its own, so each one is killed by itself.
#[cfg(unix)]
fn descendants(root: u32) -> Vec<u32> {
    let Ok(out) = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let table: Vec<(u32, u32)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid = fields.next()?.parse().ok()?;
            Some((pid, ppid))
        })
        .collect();
    let mut found = Vec::new();
    let mut front = vec![root];
    while let Some(parent) = front.pop() {
        for (pid, _) in table.iter().filter(|(_, ppid)| *ppid == parent) {
            // A table that somehow loops must not spin here.
            if *pid != root && !found.contains(pid) {
                found.push(*pid);
                front.push(*pid);
            }
        }
    }
    found
}

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// The app is exiting: CLI updates still running are cancelled and their process groups killed.
pub fn signal_shutdown() {
    SHUTDOWN.store(true, Ordering::Relaxed);
}

/// Runs a vendor CLI's own self-update (`binary args`) and waits for it: at most two minutes,
/// or until [`signal_shutdown`]. `Err` holds one short line saying why it failed.
pub fn run_cli_update(binary: &Path, args: &[&str]) -> Result<(), String> {
    run_cli_update_within(binary, args, Duration::from_secs(120), &SHUTDOWN)
}

fn run_cli_update_within(
    binary: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<(), String> {
    const MAX_LINE: usize = 200;
    // Reads the whole pipe so a chatty child never blocks on it, keeping only the last
    // non-empty line, which is where a failure says why.
    fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let (mut last, mut line) = (Vec::new(), Vec::new());
            let end = |line: &mut Vec<u8>, last: &mut Vec<u8>| {
                if line.iter().any(|b| !b.is_ascii_whitespace()) {
                    *last = std::mem::take(line);
                } else {
                    line.clear();
                }
            };
            if let Some(mut p) = pipe {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = p.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    for &b in &chunk[..n] {
                        if b == b'\n' {
                            end(&mut line, &mut last);
                        } else if line.len() < 4 * MAX_LINE {
                            line.push(b);
                        }
                    }
                }
            }
            end(&mut line, &mut last);
            String::from_utf8_lossy(&last)
                .trim()
                .chars()
                .take(MAX_LINE)
                .collect()
        })
    }
    let mut child = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .lead_group()
        .spawn()
        .map_err(|e| e.to_string())?;
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let mut why = "timed out";
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            why = "cancelled";
        } else {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Ok(None) | Err(_) => {}
            }
        }
        kill_group(child.id(), true);
        let _ = child.kill();
        let _ = child.wait();
        break None;
    };
    let (out, err) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    let Some(status) = status else {
        return Err(why.into());
    };
    if status.success() {
        return Ok(());
    }
    Err(Some(err)
        .filter(|l| !l.is_empty())
        .or(Some(out).filter(|l| !l.is_empty()))
        .unwrap_or_else(|| status.to_string()))
}

/// Extracts a version number (`X.Y...`, without a leading `v`) from `--version` stdout.
pub fn parse_cli_version(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        for raw in line.split_whitespace() {
            let token = raw.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';'));
            let ver = token.strip_prefix(['v', 'V']).unwrap_or(token);
            let Some((major, rest)) = ver.split_once('.') else {
                continue;
            };
            if !major.is_empty()
                && major.bytes().all(|b| b.is_ascii_digit())
                && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                return Some(ver.to_owned());
            }
        }
    }
    None
}

/// Signals the child's whole group: `force` is SIGKILL (Unix) or `taskkill /F`; otherwise
/// SIGTERM, or a plain `taskkill`. An empty group is fine and ignored.
pub fn kill_group(pid: u32, force: bool) {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return;
        };
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: plain syscall; the child leads its own group (`lead_group`).
        unsafe {
            libc::killpg(pid, signal);
        }
    }
    #[cfg(windows)]
    win::taskkill_tree(pid, force);
}

/// Whether a process with this id is still running.
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        if pid <= 0 {
            return false;
        }
        // SAFETY: signal 0 only checks that the process exists.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        win::pid_alive(pid)
    }
}

/// A new FIFO at `path`, opened for reading and writing. A process started with it as stdin sees
/// end of input only once the returned file is closed, which also happens when this process dies.
#[cfg(unix)]
pub fn liveness_fifo(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `name` is a valid NUL-terminated path that outlives the call.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
}

#[cfg(windows)]
mod win {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    pub const NEW_GROUP_NO_WINDOW: u32 = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;

    /// `taskkill /T` walks the child's descendants, the closest thing to `killpg`.
    pub fn taskkill_tree(pid: u32, force: bool) {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T"]);
        if force {
            cmd.arg("/F");
        }
        let run = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        // An exited child makes taskkill fail, which is fine.
        let _ = run;
    }

    /// The job every child is placed in, made once and never closed: the system closes it when the
    /// process ends, which kills whatever still runs in it. `None` when it could not be made.
    fn job() -> Option<HANDLE> {
        static JOB: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
        let handle = *JOB.get_or_init(|| {
            // SAFETY: a new unnamed job; the limit structure is plain data, zeroed then set.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if set == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(job as usize)
            }
        });
        handle.map(|h| h as HANDLE)
    }

    pub fn kill_on_exit(child: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        let Some(job) = job() else {
            return;
        };
        // SAFETY: both handles are valid; a child that already left the job or exited just fails.
        unsafe {
            AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
        }
    }

    pub fn pid_alive(pid: u32) -> bool {
        // SAFETY: the handle is checked, queried once and closed.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code) != 0;
            CloseHandle(handle);
            ok && code == STILL_ACTIVE as u32
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_running_child_is_alive_and_a_group_kill_ends_it() {
        let mut cmd = Command::new("sleep");
        cmd.arg("30").lead_group();
        let mut child = cmd.spawn().expect("spawn sleep");
        assert!(pid_alive(child.id()));
        kill_group(child.id(), true);
        child.wait().expect("reap");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_dies_with_the_thread_that_started_it() {
        use std::os::unix::process::ExitStatusExt;
        // The kernel ties the kill to the spawning thread: when it ends, so does the child.
        let mut child = std::thread::spawn(|| {
            Command::new("sleep")
                .arg("30")
                .lead_group()
                .die_with_parent()
                .spawn()
                .expect("spawn sleep")
        })
        .join()
        .expect("spawner");
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait") {
                break status;
            }
            assert!(Instant::now() < deadline, "the child outlived its parent");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn home_paths_expand_and_others_stay() {
        assert_eq!(expand_home("/etc/x"), PathBuf::from("/etc/x"));
        assert_eq!(expand_home("rel/x"), PathBuf::from("rel/x"));
        if let Some(home) = home_dir() {
            assert_eq!(expand_home("~/m/x.bin"), home.join("m/x.bin"));
        }
    }

    fn sh(script: &str, timeout: Duration) -> Result<(), String> {
        run_cli_update_within(
            Path::new("/bin/sh"),
            &["-c", script],
            timeout,
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn a_cli_update_succeeds_when_the_command_does() {
        assert_eq!(sh("echo updated", Duration::from_secs(10)), Ok(()));
    }

    #[test]
    fn a_failed_cli_update_names_the_last_line_it_printed() {
        let failed = sh("echo first; echo boom >&2; exit 3", Duration::from_secs(10));
        assert_eq!(failed, Err("boom".into()));
        let quiet = sh("echo only stdout; exit 2", Duration::from_secs(10));
        assert_eq!(quiet, Err("only stdout".into()));
        let silent = sh("exit 4", Duration::from_secs(10)).unwrap_err();
        assert!(silent.contains('4'), "{silent}");
        let missing = run_cli_update(Path::new("/no/such/xade-cli"), &["update"]);
        assert!(missing.is_err());
    }

    #[test]
    fn a_cli_update_that_hangs_is_killed_with_its_children() {
        let started = Instant::now();
        let hung = sh("sleep 30 & sleep 30", Duration::from_millis(300));
        assert_eq!(hung, Err("timed out".into()));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_noisy_cli_update_does_not_block_on_its_pipes() {
        let noisy = "head -c 300000 /dev/zero | tr '\\0' x; echo done >&2; exit 1";
        assert_eq!(sh(noisy, Duration::from_secs(20)), Err("done".into()));
    }

    #[test]
    fn the_last_line_survives_more_output_than_is_read_for_it() {
        let noisy = "head -c 200000 /dev/zero | tr '\\0' o; echo; head -c 200000 /dev/zero | tr '\\0' x >&2; echo >&2; echo 'final error' >&2; echo tail-out; exit 1";
        assert_eq!(
            sh(noisy, Duration::from_secs(20)),
            Err("final error".into())
        );
        let out_only = "yes 'line' | head -c 100000; echo 'last out'; exit 1";
        assert_eq!(
            sh(out_only, Duration::from_secs(20)),
            Err("last out".into())
        );
    }

    #[test]
    fn a_cancelled_cli_update_kills_its_group_quickly() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let result = run_cli_update_within(
            Path::new("/bin/sh"),
            &["-c", "sleep 30 & sleep 30"],
            Duration::from_secs(60),
            &cancel,
        );
        canceller.join().expect("canceller");
        assert_eq!(result, Err("cancelled".into()));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// What `kill_descendants` sweeps. The sweep itself is not run here: it reaches the whole
    /// test process, whose other tests have children of their own.
    #[test]
    fn the_tree_walk_reaches_a_grandchild() {
        // `sh` outlives its own child, so the grandchild is only found by walking.
        let mut child = Command::new("/bin/sh")
            .args(["-c", "sleep 30 & wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .lead_group()
            .spawn()
            .expect("spawn sh");
        let deadline = Instant::now() + Duration::from_secs(5);
        let grandchild = loop {
            if let Some(pid) = descendants(child.id())
                .into_iter()
                .find(|p| *p != child.id())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "the grandchild never started");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(descendants(std::process::id()).contains(&grandchild));
        kill_group(child.id(), true);
        child.wait().expect("reap");
        // The signal lands at once; launchd still has to reap the orphan it inherits.
        let deadline = Instant::now() + Duration::from_secs(5);
        while pid_alive(grandchild) {
            assert!(
                Instant::now() < deadline,
                "the group kill missed the grandchild"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn an_unused_pid_is_not_alive() {
        assert!(!pid_alive(u32::MAX));
    }

    #[test]
    fn parses_cli_version_formats() {
        assert_eq!(
            parse_cli_version("2.1.335 (Claude Code)\n"),
            Some("2.1.335".into())
        );
        assert_eq!(parse_cli_version("1.5.23\n"), Some("1.5.23".into()));
        assert_eq!(
            parse_cli_version("codex-cli 0.173.0\n"),
            Some("0.173.0".into())
        );
        assert_eq!(parse_cli_version("opencode v2.4.2\n"), Some("2.4.2".into()));
        assert_eq!(
            parse_cli_version("grok 2.0.9 (a43f92cc35ed, public 1.0.100) [unified]\n"),
            Some("2.0.9".into())
        );
        assert_eq!(
            parse_cli_version("tool V1.2.3-beta.1,\n"),
            Some("1.2.3-beta.1".into())
        );
        assert_eq!(parse_cli_version("a-low\tA (Low)\n"), None);
        assert_eq!(parse_cli_version(""), None);
    }
}
