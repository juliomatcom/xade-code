//! Xade shell environment handoff: read and remove `XADE_SHELL_*`, clean `PATH`, restore
//! overridden variables, and resolve the real host shell.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use xade_core::{
    XADE_SHELL_DIR_ENV, XADE_SHELL_ORIG_OVERRIDE_ENV, XADE_SHELL_ORIG_SHELL_ENV,
    XADE_SHELL_OVERRIDE_ENV, XADE_SHELL_PORT_ENV, XADE_SHELL_SESSION_ENV, XADE_SHELL_TOKEN_ENV,
    XADE_SHELL_UNSET_VALUE,
};

use crate::gate::ShellKind;

#[derive(Clone, Debug)]
pub struct TelemetryConfig {
    pub port: u16,
    pub token: String,
    pub session: String,
}

#[derive(Debug, Default)]
pub struct ShellEnv {
    pub shell_dir: Option<PathBuf>,
    pub orig_shell: Option<OsString>,
    pub orig_override: Option<OsString>,
    pub telemetry: Option<TelemetryConfig>,
}

fn env_string(name: &str) -> Option<String> {
    std::env::var_os(name).and_then(|value| value.into_string().ok())
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn points_inside(path: &Path, dir: &Path) -> bool {
    if path == dir || path.starts_with(dir) {
        return true;
    }
    match (path.canonicalize(), dir.canonicalize()) {
        (Ok(path), Ok(dir)) => path == dir || path.starts_with(dir),
        _ => false,
    }
}

fn restore_if_inside(name: &str, dir: &Path, original: Option<&OsStr>) {
    let Some(current) = std::env::var_os(name) else {
        return;
    };
    if !points_inside(Path::new(&current), dir) {
        return;
    }
    match original {
        Some(value) if value != OsStr::new(XADE_SHELL_UNSET_VALUE) => {
            std::env::set_var(name, value);
        }
        _ => std::env::remove_var(name),
    }
}

/// Reads all `XADE_SHELL_*` values, removes them from the process environment, strips only
/// `XADE_SHELL_DIR` from `PATH`, and restores `SHELL` and the provider override when they
/// still point at the shell directory.
pub fn take_and_clean() -> ShellEnv {
    let token = env_string(XADE_SHELL_TOKEN_ENV).filter(|value| !value.is_empty());
    let port = env_string(XADE_SHELL_PORT_ENV).and_then(|value| value.parse::<u16>().ok());
    let session = env_string(XADE_SHELL_SESSION_ENV).unwrap_or_default();
    let shell_dir = std::env::var_os(XADE_SHELL_DIR_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let orig_shell = std::env::var_os(XADE_SHELL_ORIG_SHELL_ENV);
    let override_name = env_string(XADE_SHELL_OVERRIDE_ENV).filter(|value| !value.is_empty());
    let orig_override = std::env::var_os(XADE_SHELL_ORIG_OVERRIDE_ENV);

    let keys: Vec<OsString> = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_string_lossy().starts_with("XADE_SHELL_"))
        .collect();
    for key in keys {
        std::env::remove_var(key);
    }

    if let Some(dir) = &shell_dir {
        if let Some(path) = std::env::var_os("PATH") {
            let cleaned = std::env::split_paths(&path)
                .filter(|entry| !same_path(entry, dir))
                .collect::<Vec<_>>();
            if let Ok(joined) = std::env::join_paths(cleaned) {
                std::env::set_var("PATH", joined);
            }
        }
        let shell_original = if orig_shell.is_some() {
            orig_shell.as_deref()
        } else if override_name.as_deref() == Some("SHELL") {
            orig_override.as_deref()
        } else {
            None
        };
        restore_if_inside("SHELL", dir, shell_original);
        if let Some(name) = override_name.as_deref().filter(|name| *name != "SHELL") {
            restore_if_inside(name, dir, orig_override.as_deref());
        }
    }

    let telemetry = token.zip(port).map(|(token, port)| TelemetryConfig {
        port,
        token,
        session,
    });
    ShellEnv {
        shell_dir,
        orig_shell,
        orig_override,
        telemetry,
    }
}

fn is_shell_of_type(path: &Path, target: &str) -> bool {
    path.file_name().and_then(OsStr::to_str) == Some(target)
        && xade_core::proc::is_executable_file(path)
}

/// Resolves the real host shell: original override, original `SHELL`, then `PATH`, never
/// accepting `xade-shell` itself or anything inside `XADE_SHELL_DIR`.
pub fn resolve_host_shell(kind: ShellKind, env: &ShellEnv) -> Option<PathBuf> {
    let target = kind.name();
    let dir = env.shell_dir.as_deref();
    let current_exe = std::env::current_exe().ok();

    let acceptable = |path: &Path| -> bool {
        if !is_shell_of_type(path, target) {
            return false;
        }
        if let Some(dir) = dir {
            if points_inside(path, dir) {
                return false;
            }
        }
        if let Some(exe) = &current_exe {
            if same_path(path, exe) {
                return false;
            }
        }
        true
    };

    let from_value = |value: Option<&OsStr>| -> Option<PathBuf> {
        let value = value?;
        if value == OsStr::new(XADE_SHELL_UNSET_VALUE) {
            return None;
        }
        let path = PathBuf::from(value);
        acceptable(&path).then_some(path)
    };

    if let Some(path) = from_value(env.orig_override.as_deref()) {
        return Some(path);
    }
    if let Some(path) = from_value(env.orig_shell.as_deref()) {
        return Some(path);
    }

    if let Some(path_env) = std::env::var_os("PATH") {
        for entry in std::env::split_paths(&path_env) {
            if entry.as_os_str().is_empty() {
                continue;
            }
            let entry = if entry.is_absolute() {
                entry
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&entry))
                    .unwrap_or(entry)
            };
            if let Some(dir) = dir {
                if points_inside(&entry, dir) {
                    continue;
                }
            }
            let candidate = entry.join(target);
            if acceptable(&candidate) {
                return Some(candidate);
            }
        }
    }
    let fallback = PathBuf::from("/bin").join(target);
    acceptable(&fallback).then_some(fallback)
}
