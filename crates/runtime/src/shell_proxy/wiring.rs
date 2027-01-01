//! Fixed `shell/` directory resolution and provider shell wiring construction.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::OnceLock;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(test)]
use xade_core::{supports_shell_wiring, ShellProxyStatus};
use xade_core::{ProviderId, ShellPlatform, ShellProxyInactiveReason, ShellWiring};

/// Snapshot of the user's shell-related environment variables before wiring overrides them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostEnv {
    pub shell: Option<OsString>,
    pub claude_shell: Option<OsString>,
    pub claude_git_bash_path: Option<OsString>,
    pub copilot_bash_path: Option<OsString>,
    pub path: Option<OsString>,
    pub extra_env: Vec<(OsString, OsString)>,
}

impl HostEnv {
    /// Reads the shell-related values from the current process environment without spawning a shell.
    pub fn from_process() -> Self {
        Self {
            shell: std::env::var_os("SHELL"),
            claude_shell: std::env::var_os("CLAUDE_CODE_SHELL"),
            claude_git_bash_path: std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH"),
            copilot_bash_path: std::env::var_os("COPILOT_BASH_PATH"),
            path: std::env::var_os("PATH"),
            extra_env: Vec::new(),
        }
    }

    /// Reads the shell-related values and, when `$SHELL` is `zsh`, merges exported variables from
    /// the user's login `zsh` (cached once per process) so `~/.zshrc` / `~/.zprofile` exports stay
    /// available when agents run under `xade-shell`.
    pub fn from_process_with_shell_env() -> Self {
        let mut env = Self::from_process();
        #[cfg(unix)]
        if let Some(shell) = env.shell.as_deref() {
            let shell_path = Path::new(shell);
            if shell_path.file_name().and_then(OsStr::to_str) == Some("zsh")
                && xade_core::proc::is_executable_file(shell_path)
            {
                env.extra_env = cached_zsh_env(shell_path);
            }
        }
        env
    }
}

#[cfg(unix)]
const PROBE_START: &[u8] = b"__XADE_ENV_START__\0";
#[cfg(unix)]
const PROBE_END: &[u8] = b"__XADE_ENV_END__\0";
#[cfg(unix)]
const PROBE_SCRIPT: &str =
    "printf '__XADE_ENV_START__\\0'; command env -0; printf '__XADE_ENV_END__\\0'";
#[cfg(unix)]
const PROBE_BUDGET: Duration = Duration::from_secs(2);

#[cfg(unix)]
static CACHED_ZSH_ENV: OnceLock<Vec<(OsString, OsString)>> = OnceLock::new();

#[cfg(unix)]
fn cached_zsh_env(shell: &Path) -> Vec<(OsString, OsString)> {
    CACHED_ZSH_ENV
        .get_or_init(|| {
            let existing: Vec<(OsString, OsString)> = std::env::vars_os().collect();
            let probed = probe_shell_env(shell, PROBE_BUDGET);
            filter_and_merge_probed_env(&probed, &existing)
        })
        .clone()
}

#[cfg(unix)]
pub(crate) fn probe_shell_env(shell: &Path, budget: Duration) -> Vec<(OsString, OsString)> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let deadline = Instant::now() + budget;
    let attempts: [&[&str]; 2] = [
        &["-i", "-l", "-c", PROBE_SCRIPT],
        &["-l", "-c", PROBE_SCRIPT],
    ];
    for args in attempts {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(mut child) = Command::new(shell)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let reader = child.stdout.take().map(|mut stdout| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = stdout.read_to_end(&mut buf);
                buf
            })
        });
        let exited = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break None,
            }
        };
        let output = reader
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        if exited.is_some_and(|status| status.success()) {
            let parsed = parse_probed_env(&output);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    Vec::new()
}

#[cfg(unix)]
pub(crate) fn parse_probed_env(output: &[u8]) -> Vec<(OsString, OsString)> {
    use std::os::unix::ffi::OsStrExt;

    let Some(start_idx) = output
        .windows(PROBE_START.len())
        .position(|window| window == PROBE_START)
    else {
        return Vec::new();
    };
    let rest = &output[start_idx + PROBE_START.len()..];
    let Some(end_idx) = rest
        .windows(PROBE_END.len())
        .position(|window| window == PROBE_END)
    else {
        return Vec::new();
    };
    let payload = &rest[..end_idx];
    let mut vars = Vec::new();
    for entry in payload.split(|&byte| byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(eq) = entry.iter().position(|&byte| byte == b'=') else {
            continue;
        };
        if eq == 0 {
            continue;
        }
        let key = OsStr::from_bytes(&entry[..eq]).to_os_string();
        let val = OsStr::from_bytes(&entry[eq + 1..]).to_os_string();
        vars.push((key, val));
    }
    vars
}

#[cfg(unix)]
fn is_volatile_or_reserved_key(key: &OsStr) -> bool {
    let Some(name) = key.to_str() else {
        return false;
    };
    name.starts_with("XADE_SHELL_")
        || matches!(
            name,
            "PWD"
                | "OLDPWD"
                | "SHLVL"
                | "_"
                | "SHELL"
                | "CLAUDE_CODE_SHELL"
                | "CLAUDE_CODE_GIT_BASH_PATH"
                | "COPILOT_BASH_PATH"
        )
}

#[cfg(unix)]
pub(crate) fn filter_and_merge_probed_env(
    probed: &[(OsString, OsString)],
    existing: &[(OsString, OsString)],
) -> Vec<(OsString, OsString)> {
    use std::collections::HashSet;

    let existing_keys: HashSet<&OsStr> = existing.iter().map(|(k, _)| k.as_os_str()).collect();
    let existing_path = existing
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.as_os_str());
    let mut merged = Vec::new();
    for (key, value) in probed {
        if is_volatile_or_reserved_key(key) {
            continue;
        }
        if key == "PATH" {
            let mut dirs = Vec::new();
            let mut seen = HashSet::new();
            for dir in std::env::split_paths(value) {
                if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
                    dirs.push(dir);
                }
            }
            if let Some(current_path) = existing_path {
                for dir in std::env::split_paths(current_path) {
                    if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
                        dirs.push(dir);
                    }
                }
            }
            if let Ok(joined) = std::env::join_paths(dirs) {
                merged.push((key.clone(), joined));
            }
            continue;
        }
        if !existing_keys.contains(key.as_os_str()) {
            merged.push((key.clone(), value.clone()));
        }
    }
    merged
}

const fn shell_entry_name() -> &'static str {
    if cfg!(windows) {
        "bash.exe"
    } else {
        "bash"
    }
}

fn shell_dir_has_entry(dir: &Path) -> bool {
    xade_core::proc::is_executable_file(&dir.join(shell_entry_name()))
}

/// Resolves the fixed `shell/` directory next to `xade_exe`, or the macOS app Resources path.
/// When `xade_exe` is a symlink, also tries the canonical executable path.
pub fn resolve_shell_dir(xade_exe: &Path) -> Option<PathBuf> {
    resolve_shell_dir_with(xade_exe, None).or_else(|| {
        let canonical = std::fs::canonicalize(xade_exe).ok()?;
        (canonical != xade_exe)
            .then(|| resolve_shell_dir_with(&canonical, None))
            .flatten()
    })
}

/// Resolves the fixed `shell/` directory, allowing tests to inject an explicit directory.
pub fn resolve_shell_dir_with(xade_exe: &Path, injected: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = injected {
        return shell_dir_has_entry(dir).then(|| dir.to_path_buf());
    }
    let exe_dir = xade_exe.parent()?;
    #[cfg(target_os = "macos")]
    let candidates = {
        let mut candidates = vec![exe_dir.join("shell")];
        if let Some(contents_dir) = exe_dir.parent() {
            candidates.push(contents_dir.join("Resources").join("shell"));
        }
        candidates
    };
    #[cfg(not(target_os = "macos"))]
    let candidates = vec![exe_dir.join("shell")];
    candidates.into_iter().find(|dir| shell_dir_has_entry(dir))
}

fn host_shell_name() -> String {
    shell_entry_name().into()
}

/// Builds the `ShellWiring` for a provider from the fixed shell directory and host env.
pub fn prepare_wiring(
    provider: ProviderId,
    shell_dir: &Path,
    port: u16,
    token: String,
    session_id: String,
    env: &HostEnv,
) -> Result<ShellWiring, ShellProxyInactiveReason> {
    let orig_path = env
        .extra_env
        .iter()
        .find(|(key, _)| key == "PATH")
        .map(|(_, value)| value.clone())
        .or_else(|| env.path.clone());
    let wiring = ShellWiring {
        shell_dir: shell_dir.to_path_buf(),
        host_shell_name: host_shell_name(),
        port,
        token,
        session: session_id,
        orig_shell: env.shell.clone(),
        orig_claude_shell: env.claude_shell.clone(),
        orig_claude_git_bash_path: env.claude_git_bash_path.clone(),
        orig_copilot_bash_path: env.copilot_bash_path.clone(),
        orig_path,
        extra_env: env.extra_env.clone(),
        platform: ShellPlatform::HOST,
    };
    wiring.wiring_status(provider)?;
    Ok(wiring)
}

/// Cheap status check that must not touch the filesystem or environment.
#[cfg(test)]
pub fn cheap_proxy_status(
    provider: ProviderId,
    enabled: bool,
    shell_dir_available: bool,
) -> ShellProxyStatus {
    use ShellProxyInactiveReason as Reason;
    if !enabled {
        return ShellProxyStatus::Inactive(Reason::Disabled);
    }
    if !supports_shell_wiring(provider) {
        return ShellProxyStatus::Inactive(Reason::UnsupportedProvider);
    }
    if cfg!(not(any(unix, windows))) {
        return ShellProxyStatus::Inactive(Reason::UnsupportedPlatform);
    }
    if !shell_dir_available {
        return ShellProxyStatus::Inactive(Reason::Unavailable);
    }
    ShellProxyStatus::Active
}
