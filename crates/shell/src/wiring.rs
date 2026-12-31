//! Fixed `shell/` directory resolution and provider shell wiring construction.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use xade_core::{
    supports_shell_wiring, ProviderId, ShellPlatform, ShellProxyInactiveReason, ShellProxyStatus,
    ShellWiring,
};

/// Snapshot of the user's shell-related environment variables before wiring overrides them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostEnv {
    pub shell: Option<OsString>,
    pub claude_shell: Option<OsString>,
    pub claude_git_bash_path: Option<OsString>,
    pub copilot_bash_path: Option<OsString>,
    pub path: Option<OsString>,
}

impl HostEnv {
    /// Reads the shell-related values from the current process environment.
    pub fn from_process() -> Self {
        Self {
            shell: std::env::var_os("SHELL"),
            claude_shell: std::env::var_os("CLAUDE_CODE_SHELL"),
            claude_git_bash_path: std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH"),
            copilot_bash_path: std::env::var_os("COPILOT_BASH_PATH"),
            path: std::env::var_os("PATH"),
        }
    }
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

fn host_shell_name(
    provider: ProviderId,
    shell_dir: &Path,
    env: &HostEnv,
) -> Result<String, ShellProxyInactiveReason> {
    if cfg!(windows) {
        return Ok("bash.exe".into());
    }
    #[cfg(unix)]
    {
        // Copilot and Antigravity always invoke bash, regardless of $SHELL.
        if matches!(
            provider,
            ProviderId::Claude | ProviderId::OpenCode | ProviderId::Local
        ) {
            let preferred = if provider == ProviderId::Claude {
                env.claude_shell.as_deref().or(env.shell.as_deref())
            } else {
                env.shell.as_deref()
            };
            let wants_zsh = preferred
                .and_then(|value| Path::new(value).file_name())
                .and_then(|name| name.to_str())
                == Some("zsh");
            if wants_zsh {
                // zsh falls back to the host shell without pipeline capture.
                return Err(ShellProxyInactiveReason::UnsupportedShell);
            }
        }
    }
    let _ = (provider, shell_dir, env);
    Ok("bash".into())
}

/// Builds the `ShellWiring` for a provider from the fixed shell directory and host env.
pub fn prepare_wiring(
    provider: ProviderId,
    shell_dir: &Path,
    port: u16,
    token: String,
    session_id: String,
    env: &HostEnv,
    windows_enabled: bool,
) -> Result<ShellWiring, ShellProxyInactiveReason> {
    let host_shell_name = host_shell_name(provider, shell_dir, env)?;
    let wiring = ShellWiring {
        shell_dir: shell_dir.to_path_buf(),
        host_shell_name,
        port,
        token,
        session: session_id,
        orig_shell: env.shell.clone(),
        orig_claude_shell: env.claude_shell.clone(),
        orig_claude_git_bash_path: env.claude_git_bash_path.clone(),
        orig_copilot_bash_path: env.copilot_bash_path.clone(),
        orig_path: env.path.clone(),
        platform: ShellPlatform::HOST,
        windows_enabled,
    };
    wiring.wiring_status(provider)?;
    Ok(wiring)
}

/// Cheap status check that must not touch the filesystem or environment.
pub fn cheap_proxy_status(
    provider: ProviderId,
    enabled: bool,
    shell_dir_available: bool,
    windows_enabled: bool,
) -> ShellProxyStatus {
    use ShellProxyInactiveReason as Reason;
    if !enabled {
        return ShellProxyStatus::Inactive(Reason::Disabled);
    }
    if !supports_shell_wiring(provider) {
        return ShellProxyStatus::Inactive(Reason::UnsupportedProvider);
    }
    if (cfg!(windows) && !windows_enabled) || cfg!(not(any(unix, windows))) {
        return ShellProxyStatus::Inactive(Reason::UnsupportedPlatform);
    }
    if !shell_dir_available {
        return ShellProxyStatus::Inactive(Reason::Unavailable);
    }
    ShellProxyStatus::Active
}
