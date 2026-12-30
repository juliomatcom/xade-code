//! Built-in validators and the Markdown formatter behind `xade check` and `xade fmt`.

mod changed_lines;
pub mod cli;
mod expr;
mod json_check;
mod markdown;
pub mod mcp;
mod shell;
mod toml_check;
mod workflow;
mod yaml;

#[cfg(test)]
mod tests;

pub(crate) use xade_core::tools::sanitize_text;

use std::fmt;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use dprint_core::configuration::NewLineKind;
use dprint_plugin_markdown::configuration::{ConfigurationBuilder, TextWrap};
use dprint_plugin_markdown::ArenaPool;

/// The most paths one `xade check` or `xade fmt` invocation accepts.
pub const MAX_PATHS: usize = 200;
/// The largest file a checker or formatter reads (4 MiB).
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
/// The most diagnostics a check prints. The final `xade-check:` line always follows them.
pub const MAX_DIAGNOSTICS: usize = 50;

#[derive(Debug, thiserror::Error)]
pub enum ToolsError {
    #[error("missing file: {0}")]
    Missing(String),
    #[error("not a regular file: {0}")]
    NotRegularFile(String),
    #[error("file too large (max 4 MB): {0}")]
    FileTooLarge(String),
    #[error("unsupported file: {0}")]
    Unsupported(String),
    #[error("cannot read '{path}': {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot write '{path}': {source}")]
    Write {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("not valid UTF-8: {0}")]
    NotUtf8(String),
    #[error("too many paths: {0} (max 200)")]
    TooManyPaths(usize),
    #[error("no paths given")]
    NoPaths,
    #[error("{0}")]
    Format(String),
    #[error("{0} not found")]
    MissingShell(String),
    #[error("shell check timed out: {0}")]
    ShellTimeout(String),
    #[error("cannot run '{program}': {source}")]
    ShellSpawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("shell could not run '{path}' (exit code {code})")]
    ShellCouldNotRun { path: String, code: i32 },
    #[error("timed out")]
    TimedOut,
}

/// A problem found in a checked file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl Diagnostic {
    pub fn format(&self) -> String {
        format!(
            "{}:{}:{}: {}",
            sanitize_text(&self.path),
            self.line,
            self.column,
            sanitize_text(&self.message)
        )
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format())
    }
}

/// The result of checking a batch of paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRun {
    /// Regular files checked.
    pub files: usize,
    /// Total issues found, including those cut by the 50 printed-diagnostic cap.
    pub issues: usize,
    /// The first [`MAX_DIAGNOSTICS`] diagnostics, in discovery order.
    pub diagnostics: Vec<Diagnostic>,
    /// An operational error; when set the exit code is 2 and the final line says `error`.
    pub error: Option<String>,
    /// Display paths in input order, used for the `Report as:` line.
    pub paths: Vec<String>,
}

impl CheckRun {
    fn error(paths: Vec<String>, reason: String) -> Self {
        Self {
            files: 0,
            issues: 0,
            diagnostics: Vec::new(),
            error: Some(sanitize_text(&reason)),
            paths: paths.into_iter().map(|path| sanitize_text(&path)).collect(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        if self.error.is_some() {
            2
        } else if self.issues > 0 {
            1
        } else if self.files > 0 {
            0
        } else {
            2
        }
    }

    pub fn ok(&self) -> bool {
        self.exit_code() == 0
    }

    /// The final `xade-check:` sentinel line.
    pub fn sentinel(&self) -> String {
        if let Some(error) = &self.error {
            format!("xade-check: error {}", sanitize_text(error))
        } else if self.issues > 0 {
            format!(
                "xade-check: failed files={} issues={}",
                self.files, self.issues
            )
        } else if self.files > 0 {
            format!("xade-check: ok files={}", self.files)
        } else {
            "xade-check: error no files checked".into()
        }
    }

    pub fn report_command(&self) -> String {
        format!("Report as: {}", xade_core::check_command(&self.paths))
    }

    /// The exact text `xade check` prints for this run.
    pub fn render(&self) -> String {
        let mut out = String::new();
        if self.error.is_some() {
            out.push_str(&self.sentinel());
            out.push('\n');
            return out;
        }
        for diagnostic in &self.diagnostics {
            out.push_str(&diagnostic.format());
            out.push('\n');
        }
        out.push_str(&self.report_command());
        out.push('\n');
        out.push_str(&self.sentinel());
        out.push('\n');
        out
    }
}

/// Checks `paths` relative to `root`, using `root` as the local-link boundary for Markdown.
pub fn check_paths(root: &Path, paths: &[PathBuf]) -> CheckRun {
    let displays: Vec<String> = paths
        .iter()
        .map(|path| sanitize_text(&path.display().to_string()))
        .collect();
    if paths.is_empty() {
        return CheckRun::error(displays, ToolsError::NoPaths.to_string());
    }
    if paths.len() > MAX_PATHS {
        return CheckRun::error(displays, ToolsError::TooManyPaths(paths.len()).to_string());
    }
    let root = absolute_root(root);
    let entries: Vec<(PathBuf, String)> = paths
        .iter()
        .zip(displays.iter())
        .map(|(path, display)| (absolute_for(&root, path), display.clone()))
        .collect();
    check_entries_with_deadline(&root, &entries, None)
}

/// The bash usable for local commands on Windows, never WSL's `bash.exe`; `None` elsewhere or
/// when Git Bash is not installed.
pub fn local_bash() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        shell::bash_program()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Checks already-resolved absolute files. `deadline` bounds the whole batch (used by MCP calls).
pub(crate) fn check_entries_with_deadline(
    root: &Path,
    entries: &[(PathBuf, String)],
    deadline: Option<Instant>,
) -> CheckRun {
    let displays: Vec<String> = entries
        .iter()
        .map(|(_, display)| sanitize_text(display))
        .collect();
    let mut run = CheckRun {
        files: 0,
        issues: 0,
        diagnostics: Vec::new(),
        error: None,
        paths: displays.clone(),
    };
    for ((abs, _), safe_display) in entries.iter().zip(displays.iter()) {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return CheckRun::error(displays.clone(), ToolsError::TimedOut.to_string());
        }
        match check_one_file(root, abs, safe_display, deadline) {
            Ok(findings) => {
                run.files += 1;
                run.issues += findings.len();
                for finding in findings {
                    if run.diagnostics.len() < MAX_DIAGNOSTICS {
                        run.diagnostics.push(Diagnostic {
                            path: safe_display.clone(),
                            line: finding.line,
                            column: finding.column,
                            message: sanitize_text(&finding.message),
                        });
                    }
                }
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    return CheckRun::error(displays.clone(), ToolsError::TimedOut.to_string());
                }
            }
            Err(ToolsError::TimedOut) => {
                return CheckRun::error(displays.clone(), ToolsError::TimedOut.to_string());
            }
            Err(error) => return CheckRun::error(displays.clone(), error.to_string()),
        }
    }
    run
}

/// Formats Markdown text, keeping the file's own line endings. Tables stay as written: aligning
/// them takes the formatter memory that grows with the square of their cells (1 GB for 50 KB).
pub fn format_markdown(text: &str) -> Result<String, ToolsError> {
    let mut builder = ConfigurationBuilder::new();
    builder
        .text_wrap(TextWrap::Maintain)
        .new_line_kind(NewLineKind::Auto)
        .table_skip_format(true);
    let config = builder.build();
    let pool = ArenaPool::new();
    let formatted = dprint_plugin_markdown::format_text(text, &config, &pool, |_, _, _| Ok(None))
        .map_err(|error| ToolsError::Format(error.to_string()))?;
    Ok(formatted.unwrap_or_else(|| text.to_owned()))
}

pub use changed_lines::format_markdown_changes;

/// Formats a Markdown file in place; returns whether its contents changed.
pub fn format_file(path: &Path) -> Result<bool, ToolsError> {
    let display = sanitize_text(&path.display().to_string());
    format_path(&display, path, true)
}

pub(crate) fn validate_format_target(abs: &Path, display: &str) -> Result<(), ToolsError> {
    validate_regular_file(abs, display)?;
    if !is_markdown_path(abs) {
        return Err(ToolsError::Unsupported(display.to_string()));
    }
    Ok(())
}

pub(crate) fn format_path(display: &str, abs: &Path, write: bool) -> Result<bool, ToolsError> {
    validate_format_target(abs, display)?;
    let bytes = read_regular_file(abs, display)?;
    let text = String::from_utf8(bytes).map_err(|_| ToolsError::NotUtf8(display.to_string()))?;
    let formatted = format_markdown(&text)?;
    let changed = formatted != text;
    if changed && write {
        std::fs::write(abs, formatted.as_bytes()).map_err(|source| ToolsError::Write {
            path: display.to_string(),
            source,
        })?;
    }
    Ok(changed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pos {
    pub line: usize,
    pub column: usize,
}

impl Pos {
    pub(crate) fn new(line: usize, column: usize) -> Self {
        Self {
            line: line.max(1),
            column: column.max(1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl Finding {
    pub(crate) fn new(line: usize, column: usize, message: impl Into<String>) -> Self {
        Self {
            line: line.max(1),
            column: column.max(1),
            message: message.into(),
        }
    }

    pub(crate) fn at(pos: Pos, message: impl Into<String>) -> Self {
        Self::new(pos.line, pos.column, message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Markdown,
    Workflow,
    Yaml,
    Json { jsonc: bool },
    Toml,
    Shell(shell::ShellKind),
}

/// Whether `path` is a supported regular file this crate can check. Markdown, JSON/JSONC, TOML
/// and GitHub workflows are accepted from metadata alone (their check reports invalid UTF-8
/// when read); plain YAML reads its text to skip template markers (`{{`), so Helm and Jinja
/// templates stay unsupported. Shell scripts (`sh` shebang or none) are supported; other
/// shebangs and extensionless or unknown files need a recognized shell shebang in the first
/// 256 bytes.
pub fn is_supported_file(path: &Path) -> bool {
    let display = sanitize_text(&path.display().to_string());
    let Some(kind) = classify(path, "") else {
        let Some(preview) = read_preview(path, &display) else {
            return false;
        };
        return shell::shebang_kind(&preview).is_some();
    };
    match kind {
        FileKind::Yaml => {
            let Ok(bytes) = read_regular_file(path, &display) else {
                return false;
            };
            let Ok(text) = String::from_utf8(bytes) else {
                return false;
            };
            !text.contains("{{")
        }
        FileKind::Markdown | FileKind::Json { .. } | FileKind::Toml | FileKind::Workflow => {
            validate_regular_file(path, &display).is_ok()
        }
        FileKind::Shell(_) => {
            let Some(preview) = read_preview(path, &display) else {
                return false;
            };
            classify(path, &preview).is_some()
        }
    }
}

/// Reads at most the first 256 bytes of a regular supported-size file for shebang detection.
fn read_preview(path: &Path, display: &str) -> Option<String> {
    validate_regular_file(path, display).ok()?;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(256).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn check_one_file(
    root: &Path,
    abs: &Path,
    display: &str,
    deadline: Option<Instant>,
) -> Result<Vec<Finding>, ToolsError> {
    let bytes = read_regular_file(abs, display)?;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            if classifies_by_path(abs) {
                return Ok(vec![Finding::new(1, 1, "file is not valid UTF-8")]);
            }
            return Err(ToolsError::Unsupported(display.to_string()));
        }
    };
    let kind = classify(abs, &text).ok_or_else(|| ToolsError::Unsupported(display.to_string()))?;
    match kind {
        FileKind::Markdown => Ok(markdown::check(root, &canonical_parent_file(abs), &text)),
        FileKind::Workflow => Ok(workflow::check(&text)),
        FileKind::Yaml => Ok(yaml::check(&text)),
        FileKind::Json { jsonc } => Ok(json_check::check(&text, jsonc)),
        FileKind::Toml => Ok(toml_check::check(&text)),
        FileKind::Shell(shell) => shell::check(shell, abs, display, deadline),
    }
}

fn classify(path: &Path, text: &str) -> Option<FileKind> {
    if is_github_workflow(path) {
        return Some(FileKind::Workflow);
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("md" | "markdown") => Some(FileKind::Markdown),
        Some("yml" | "yaml") => Some(FileKind::Yaml),
        Some("json") => {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            Some(FileKind::Json {
                jsonc: is_jsonc_json(path, &name),
            })
        }
        Some("jsonc") => Some(FileKind::Json { jsonc: true }),
        Some("toml") => Some(FileKind::Toml),
        Some("sh") => {
            if shell::has_shebang(text) {
                shell::shebang_kind(text).map(FileKind::Shell)
            } else {
                Some(FileKind::Shell(shell::ShellKind::Bash))
            }
        }
        _ => shell::shebang_kind(text).map(FileKind::Shell),
    }
}

fn classifies_by_path(path: &Path) -> bool {
    if is_github_workflow(path) {
        return true;
    }
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("md" | "markdown" | "yml" | "yaml" | "json" | "jsonc" | "toml" | "sh")
    )
}

/// Whether the file name says Markdown.
pub fn is_markdown_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("md" | "markdown")
    )
}

fn is_github_workflow(path: &Path) -> bool {
    let is_yaml_ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"));
    if !is_yaml_ext {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    let Some(grand) = parent.parent() else {
        return false;
    };
    let workflows = parent
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("workflows"));
    let github = grand
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == ".github");
    workflows && github
}

fn is_jsonc_json(path: &Path, name_lower: &str) -> bool {
    if (name_lower.starts_with("tsconfig") || name_lower.starts_with("jsconfig"))
        && name_lower.ends_with(".json")
    {
        return true;
    }
    if matches!(name_lower, "devcontainer.json" | ".eslintrc.json") {
        return true;
    }
    path.parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(".vscode"))
}

fn read_regular_file(abs: &Path, display: &str) -> Result<Vec<u8>, ToolsError> {
    validate_regular_file(abs, display)?;
    let file = std::fs::File::open(abs).map_err(|source| map_read_error(display, source))?;
    let meta = file.metadata().map_err(|source| ToolsError::Read {
        path: display.to_string(),
        source,
    })?;
    if !meta.is_file() {
        return Err(ToolsError::NotRegularFile(display.to_string()));
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Err(ToolsError::FileTooLarge(display.to_string()));
    }
    let mut bytes = Vec::new();
    let mut limited = file.take((MAX_FILE_BYTES + 1) as u64);
    limited
        .read_to_end(&mut bytes)
        .map_err(|source| ToolsError::Read {
            path: display.to_string(),
            source,
        })?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ToolsError::FileTooLarge(display.to_string()));
    }
    Ok(bytes)
}

fn validate_regular_file(abs: &Path, display: &str) -> Result<(), ToolsError> {
    let metadata = std::fs::metadata(abs).map_err(|source| map_read_error(display, source))?;
    if !metadata.is_file() {
        return Err(ToolsError::NotRegularFile(display.to_string()));
    }
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(ToolsError::FileTooLarge(display.to_string()));
    }
    Ok(())
}

fn map_read_error(display: &str, source: std::io::Error) -> ToolsError {
    if source.kind() == std::io::ErrorKind::NotFound {
        ToolsError::Missing(display.to_string())
    } else {
        ToolsError::Read {
            path: display.to_string(),
            source,
        }
    }
}

fn absolute_root(root: &Path) -> PathBuf {
    let base = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(root))
            .unwrap_or_else(|_| root.to_path_buf())
    };
    std::fs::canonicalize(&base).unwrap_or_else(|_| lexical_normalize(&base))
}

fn absolute_for(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        lexical_normalize(path)
    } else {
        lexical_normalize(&root.join(path))
    }
}

/// Resolves a symlinked parent folder (e.g. `/tmp` → `/private/tmp`) for link containment.
fn canonical_parent_file(path: &Path) -> PathBuf {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return path.to_path_buf();
    };
    match std::fs::canonicalize(parent) {
        Ok(canonical) => canonical.join(name),
        Err(_) => path.to_path_buf(),
    }
}

/// Line-start index and incremental column counting for diagnostics.
pub(crate) struct LineIndex<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let mut line_starts = vec![0usize];
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push(index + 1);
            }
        }
        Self { text, line_starts }
    }

    /// Position for a byte offset. When `previous` is the last position returned (same or earlier
    /// offset), columns on the same line are counted only from that offset, not from line start.
    pub(crate) fn position(&self, byte_offset: usize, previous: Option<(usize, Pos)>) -> Pos {
        let mut offset = byte_offset.min(self.text.len());
        while offset > 0 && !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line_index = match self.line_starts.binary_search(&offset) {
            Ok(index) => index,
            Err(index) => index.saturating_sub(1),
        };
        let line = line_index + 1;
        let line_start = self.line_starts.get(line_index).copied().unwrap_or(0);
        let column = match previous {
            Some((previous_offset, previous_pos))
                if previous_pos.line == line && previous_offset <= offset =>
            {
                let from = previous_offset.max(line_start);
                previous_pos.column + self.text[from..offset].chars().count()
            }
            _ => self.text[line_start..offset].chars().count() + 1,
        };
        Pos::new(line, column)
    }
}

pub(crate) fn pos_at(text: &str, byte_offset: usize) -> Pos {
    LineIndex::new(text).position(byte_offset, None)
}

pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let absolute = path.is_absolute();
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let popped = out.pop();
                if !popped && !absolute {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}
