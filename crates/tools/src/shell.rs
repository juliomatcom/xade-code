//! Shell syntax checks by running `bash -n` / `sh -n` on the absolute path.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use xade_core::proc::LeadGroup;

use crate::{Finding, ToolsError};

const SHELL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellKind {
    Bash,
    Sh,
}

impl ShellKind {
    fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Sh => "sh",
        }
    }
}

pub(crate) fn has_shebang(text: &str) -> bool {
    text.lines()
        .next()
        .is_some_and(|line| line.starts_with("#!"))
}

pub(crate) fn shebang_kind(text: &str) -> Option<ShellKind> {
    let first = text.lines().next()?;
    let rest = first.strip_prefix("#!")?;
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let command = *tokens.first()?;
    let base = command.rsplit('/').next().unwrap_or(command);
    match base {
        "sh" => Some(ShellKind::Sh),
        "bash" => Some(ShellKind::Bash),
        "env" => {
            for token in &tokens[1..] {
                if token.starts_with('-') || token.contains('=') {
                    continue;
                }
                let base = token.rsplit('/').next().unwrap_or(token);
                return match base {
                    "sh" => Some(ShellKind::Sh),
                    "bash" => Some(ShellKind::Bash),
                    _ => None,
                };
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn check(
    kind: ShellKind,
    abs_path: &Path,
    display: &str,
    call_deadline: Option<Instant>,
) -> Result<Vec<Finding>, ToolsError> {
    let now = Instant::now();
    let own_deadline = now + SHELL_TIMEOUT;
    let (deadline, bounded_by_call) = match call_deadline {
        Some(call) if call <= own_deadline => (call, true),
        _ => (own_deadline, false),
    };
    if now >= deadline {
        return Err(if bounded_by_call {
            ToolsError::TimedOut
        } else {
            ToolsError::ShellTimeout(display.to_string())
        });
    }
    let program = program_for(kind)?;
    let mut command = Command::new(&program);
    command.arg("-n");
    #[cfg(windows)]
    command.arg(shell_path_text(&abs_path.to_string_lossy()));
    #[cfg(not(windows))]
    command.arg(abs_path);
    command
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .lead_group();
    let spawned = {
        let _guard = xade_core::proc::spawn_guard();
        command.spawn()
    };
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ToolsError::MissingShell(kind.name().to_string()));
        }
        Err(source) => {
            return Err(ToolsError::ShellSpawn {
                program: kind.name().to_string(),
                source,
            });
        }
    };
    let out_thread = child.stdout.take().map(drain);
    let err_thread = child.stderr.take().map(drain);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Ok(None) | Err(_) => {
                xade_core::proc::kill_group(child.id(), true);
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = out_thread
        .and_then(|thread| thread.join().ok())
        .unwrap_or_default();
    let stderr = err_thread
        .and_then(|thread| thread.join().ok())
        .unwrap_or_default();
    let Some(status) = status else {
        return Err(if bounded_by_call {
            ToolsError::TimedOut
        } else {
            ToolsError::ShellTimeout(display.to_string())
        });
    };
    if status.success() {
        return Ok(Vec::new());
    }
    if let Some(code @ (126 | 127)) = status.code() {
        return Err(ToolsError::ShellCouldNotRun {
            path: display.to_string(),
            code,
        });
    }
    let err_text = String::from_utf8_lossy(&stderr);
    let out_text = String::from_utf8_lossy(&stdout);
    let text = if err_text.trim().is_empty() {
        out_text.as_ref()
    } else {
        err_text.as_ref()
    };
    let mut findings = parse_shell_findings(text);
    if findings.is_empty() {
        findings.push(Finding::new(
            1,
            1,
            format!("{} -n failed ({status})", kind.name()),
        ));
    }
    Ok(findings)
}

fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if output.len() < MAX_OUTPUT {
                        let room = MAX_OUTPUT - output.len();
                        let take = room.min(count);
                        output.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        output
    })
}

fn parse_shell_findings(text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some((line_no, message)) = split_shell_error(line) else {
            continue;
        };
        let message = message.trim();
        if message.is_empty() || message.starts_with('`') {
            continue;
        }
        findings.push(Finding::new(line_no, 1, message.to_string()));
    }
    if findings.is_empty() {
        if let Some(first) = text.lines().map(str::trim).find(|line| !line.is_empty()) {
            findings.push(Finding::new(1, 1, first.to_string()));
        }
    }
    findings
}

fn split_shell_error(line: &str) -> Option<(usize, &str)> {
    if let Some(index) = line.find(": line ") {
        let rest = &line[index + 7..];
        if let Some((number, after)) = rest.split_once(':') {
            if let Ok(line_no) = number.trim().parse::<usize>() {
                let message = after.strip_prefix(' ').unwrap_or(after);
                return Some((line_no, message));
            }
        }
    }
    let mut search = line;
    while let Some(index) = search.find(": ") {
        let rest = &search[index + 2..];
        if let Some((digits, after)) = rest.split_once(':') {
            if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                if let Ok(line_no) = digits.parse::<usize>() {
                    let message = after.strip_prefix(' ').unwrap_or(after);
                    return Some((line_no, message));
                }
            }
        }
        search = &search[index + 2..];
    }
    None
}

#[cfg(any(windows, test))]
/// Path text handed to Git Bash: strips Windows `\\?\` prefixes and uses `/` separators.
pub(crate) fn shell_path_text(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", rest.replace('\\', "/"));
    }
    let stripped = path.strip_prefix(r"\\?\").unwrap_or(path);
    stripped.replace('\\', "/")
}

#[cfg(not(windows))]
fn program_for(kind: ShellKind) -> Result<PathBuf, ToolsError> {
    Ok(PathBuf::from(kind.name()))
}

/// Git Bash on Windows (never WSL's `bash.exe`), when installed.
#[cfg(windows)]
pub(crate) fn bash_program() -> Option<PathBuf> {
    program_for(ShellKind::Bash).ok()
}

#[cfg(windows)]
fn program_for(kind: ShellKind) -> Result<PathBuf, ToolsError> {
    let exe = match kind {
        ShellKind::Bash => "bash.exe",
        ShellKind::Sh => "sh.exe",
    };
    let mut candidates = Vec::new();
    for variable in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(variable) {
            let base = PathBuf::from(base);
            candidates.push(base.join("Git").join("bin").join(exe));
            candidates.push(base.join("Git").join("usr").join("bin").join(exe));
            candidates.push(base.join("Programs").join("Git").join("bin").join(exe));
            candidates.push(
                base.join("Programs")
                    .join("Git")
                    .join("usr")
                    .join("bin")
                    .join(exe),
            );
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let lower = dir.to_string_lossy().to_ascii_lowercase();
            // WSL's bash.exe lives under System32/WindowsApps; never use it for local files.
            if lower.contains("system32")
                || lower.contains("syswow64")
                || lower.contains("windowsapps")
            {
                continue;
            }
            candidates.push(dir.join(exe));
        }
    }
    if let Some(found) = candidates.into_iter().find(|path| path.is_file()) {
        return Ok(found);
    }
    Err(ToolsError::MissingShell(if kind == ShellKind::Bash {
        "Git Bash".to_string()
    } else {
        "Git sh".to_string()
    }))
}
