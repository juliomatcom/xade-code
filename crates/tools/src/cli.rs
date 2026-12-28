//! Headless command runners for `xade check` and `xade fmt`.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{check_paths, format_path, sanitize_text, validate_format_target, MAX_PATHS};

pub const CHECK_USAGE: &str = "Usage: xade check [--] <paths...>

Check Markdown (frontmatter, local links), GitHub Actions workflows, YAML,
JSON/JSONC, TOML and shell files.

A folder named check opens with ./check.

Options:
  -h, --help       Print this help";

pub const FMT_USAGE: &str = "Usage: xade fmt [--check] [--] <paths...>

Format Markdown files in place. --check lists files that would change and exits 1.

A folder named fmt opens with ./fmt.

Options:
  --check          Check formatting without writing
  -h, --help       Print this help";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CliResult {
    pub fn print(&self) {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let _ = out.write_all(self.stdout.as_bytes());
        let _ = out.flush();
        let stderr = std::io::stderr();
        let mut err = stderr.lock();
        let _ = err.write_all(self.stderr.as_bytes());
        let _ = err.flush();
    }
}

/// Runs `xade check [--] <paths...>` from `root`.
pub fn check(root: &Path, args: &[OsString]) -> CliResult {
    let mut options_done = false;
    let mut paths = Vec::new();
    for arg in args {
        let text = arg.to_string_lossy();
        if !options_done {
            if text == "--" {
                options_done = true;
                continue;
            }
            if text == "-h" || text == "--help" {
                return CliResult {
                    code: 0,
                    stdout: format!("{CHECK_USAGE}\n"),
                    stderr: String::new(),
                };
            }
            if text.starts_with('-') && text != "-" {
                return CliResult {
                    code: 2,
                    stdout: format!(
                        "xade-check: error unknown option '{}'\n",
                        sanitize_text(&text)
                    ),
                    stderr: String::new(),
                };
            }
        }
        paths.push(PathBuf::from(arg));
    }
    let run = check_paths(root, &paths);
    CliResult {
        code: run.exit_code(),
        stdout: run.render(),
        stderr: String::new(),
    }
}

/// Runs `xade fmt [--check] [--] <paths...>` from `root`.
pub fn fmt(root: &Path, args: &[OsString]) -> CliResult {
    let mut check_only = false;
    let mut options_done = false;
    let mut paths = Vec::new();
    for arg in args {
        let text = arg.to_string_lossy();
        if !options_done {
            if text == "--" {
                options_done = true;
                continue;
            }
            if text == "-h" || text == "--help" {
                return CliResult {
                    code: 0,
                    stdout: format!("{FMT_USAGE}\n"),
                    stderr: String::new(),
                };
            }
            if text == "--check" {
                check_only = true;
                continue;
            }
            if text.starts_with('-') && text != "-" {
                return fmt_error(format!("unknown option '{text}'"));
            }
        }
        paths.push(PathBuf::from(arg));
    }
    if paths.is_empty() {
        return fmt_error("no paths given".into());
    }
    if paths.len() > MAX_PATHS {
        return fmt_error(format!("too many paths: {} (max {MAX_PATHS})", paths.len()));
    }
    let root = crate::absolute_root(root);
    let resolved: Vec<(String, PathBuf)> = paths
        .iter()
        .map(|path| {
            let display = sanitize_text(&path.display().to_string());
            let joined = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            (display, crate::lexical_normalize(&joined))
        })
        .collect();
    for (display, absolute) in &resolved {
        if let Err(error) = validate_format_target(absolute, display) {
            return fmt_error(error.to_string());
        }
    }
    let mut changed = Vec::new();
    for (display, absolute) in &resolved {
        match format_path(display, absolute, !check_only) {
            Ok(true) => changed.push(display.clone()),
            Ok(false) => {}
            Err(error) => return fmt_error(error.to_string()),
        }
    }
    if check_only && !changed.is_empty() {
        let mut stdout = String::new();
        for path in &changed {
            stdout.push_str(&format!(
                "xade fmt: would reformat {}\n",
                sanitize_text(path)
            ));
        }
        return CliResult {
            code: 1,
            stdout,
            stderr: String::new(),
        };
    }
    CliResult {
        code: 0,
        stdout: String::new(),
        stderr: String::new(),
    }
}

fn fmt_error(reason: String) -> CliResult {
    CliResult {
        code: 2,
        stdout: String::new(),
        stderr: format!("xade fmt: error: {}\n", sanitize_text(&reason)),
    }
}
