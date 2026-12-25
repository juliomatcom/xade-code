//! `xade --mcp-tools <root>`: read-only stdio MCP server exposing `xade_check`.

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{check_entries_with_deadline, lexical_normalize, sanitize_text, MAX_PATHS};

/// The per-call deadline for MCP `xade_check` calls.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(60);

const TOOL_DESCRIPTION: &str = "Check Markdown (frontmatter, local links), YAML, GitHub Actions workflows, JSON, TOML and shell files for errors. Use it after editing such files instead of a one-off script. Paths are relative to the session folder. Report the check with the command the result prints. To format Markdown, run \"{exe}\" fmt <file>.";

const SERVER_INSTRUCTIONS: &str = "After editing Markdown, YAML, GitHub Actions workflow, JSON, TOML or shell files, run xade_check on them: for those files it is the smallest relevant check, so do not run test suites or one-off scripts for them. If code changed too, also run the tests that cover it. Skip xade_check while Xade checks are off.";

struct Server {
    root: PathBuf,
    description: String,
    deadline: Duration,
}

impl Server {
    fn new(root: &Path, deadline: Duration) -> Result<Self, String> {
        let root = std::fs::canonicalize(root).map_err(|error| {
            format!(
                "invalid root folder '{}': {error}",
                sanitize_text(&root.display().to_string())
            )
        })?;
        let metadata = std::fs::metadata(&root).map_err(|error| {
            format!(
                "invalid root folder '{}': {error}",
                sanitize_text(&root.display().to_string())
            )
        })?;
        if !metadata.is_dir() {
            return Err(format!(
                "invalid root folder '{}': not a folder",
                sanitize_text(&root.display().to_string())
            ));
        }
        let executable = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("xade"));
        let executable = sanitize_text(&executable.display().to_string());
        let description = TOOL_DESCRIPTION.replace("{exe}", &executable);
        Ok(Self {
            root,
            description,
            deadline,
        })
    }

    fn tool_definition(&self) -> Value {
        json!({
            "name": xade_core::CHECK_TOOL_NAME,
            "description": self.description,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["paths"]
            },
            "annotations": {"readOnlyHint": true}
        })
    }

    fn check_call(&self, arguments: &Value) -> Value {
        let Some(object) = arguments.as_object() else {
            return error_result("missing 'paths'");
        };
        let Some(paths) = object.get("paths") else {
            return error_result("missing 'paths'");
        };
        let Some(items) = paths.as_array() else {
            return error_result("'paths' must be an array of strings");
        };
        let mut requested = Vec::with_capacity(items.len());
        for item in items {
            match item.as_str() {
                Some(path) => requested.push(path.to_string()),
                None => return error_result("'paths' must contain only strings"),
            }
        }
        if requested.is_empty() {
            return error_result("no paths given");
        }
        if requested.len() > MAX_PATHS {
            return error_result(format!(
                "too many paths: {} (max {MAX_PATHS})",
                requested.len()
            ));
        }
        let deadline = Instant::now() + self.deadline;
        let mut entries = Vec::with_capacity(requested.len());
        for path in &requested {
            match resolve_path(&self.root, path) {
                Ok(entry) => entries.push(entry),
                Err(reason) => return error_result(&reason),
            }
        }
        let run = check_entries_with_deadline(&self.root, &entries, Some(deadline));
        let is_error = run.error.is_some();
        let text = run.render().trim_end_matches('\n').to_owned();
        tool_result(text, is_error)
    }

    fn serve(&self, input: &mut dyn BufRead, output: &mut dyn Write) -> std::io::Result<()> {
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            let read = input.read_until(b'\n', &mut buffer)?;
            if read == 0 {
                break;
            }
            let Ok(message) = serde_json::from_slice::<Value>(&buffer) else {
                continue;
            };
            let Some(id) = message.get("id").cloned() else {
                continue;
            };
            let params = &message["params"];
            let result = match message["method"].as_str().unwrap_or_default() {
                "initialize" => Ok(json!({
                    "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                    "capabilities": {"tools": {}},
                    "serverInfo": {
                        "name": xade_core::TOOLS_MCP_SERVER_NAME,
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": SERVER_INSTRUCTIONS,
                })),
                "ping" => Ok(json!({})),
                "tools/list" => Ok(json!({"tools": [self.tool_definition()]})),
                "tools/call" if params["name"] == xade_core::CHECK_TOOL_NAME => {
                    Ok(self.check_call(&params["arguments"]))
                }
                "tools/call" => Err((-32602, "unknown tool")),
                _ => Err((-32601, "method not found")),
            };
            let reply = match result {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err((code, message)) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": code, "message": message},
                }),
            };
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
        Ok(())
    }
}

/// Runs the tools MCP server with arguments after `--mcp-tools`. Returns its exit code.
pub fn run_cli(
    args: &[OsString],
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    errors: &mut dyn Write,
    deadline: Duration,
) -> i32 {
    if args.is_empty() {
        let _ = writeln!(errors, "xade --mcp-tools: missing root folder");
        let _ = errors.flush();
        return 2;
    }
    if args.len() > 1 {
        let _ = writeln!(errors, "xade --mcp-tools: expected a single root folder");
        let _ = errors.flush();
        return 2;
    }
    let server = match Server::new(Path::new(args[0].as_os_str()), deadline) {
        Ok(server) => server,
        Err(error) => {
            let _ = writeln!(errors, "xade --mcp-tools: {error}");
            let _ = errors.flush();
            return 2;
        }
    };
    match server.serve(input, output) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error,
    })
}

fn error_result(reason: impl AsRef<str>) -> Value {
    tool_result(
        format!("xade-check: error {}", sanitize_text(reason.as_ref())),
        true,
    )
}

fn resolve_path(root: &Path, requested: &str) -> Result<(PathBuf, String), String> {
    if requested.is_empty() {
        return Err("empty path".into());
    }
    let display = sanitize_text(requested);
    let raw = Path::new(requested);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    let normalized = lexical_normalize(&joined);
    let resolved = resolve_existing_ancestor(&normalized, 0)
        .map_err(|_| "outside the session folder or unreadable".to_string())?;
    if !resolved.starts_with(root) {
        return Err("outside the session folder or unreadable".into());
    }
    Ok((resolved, display))
}

/// Resolves canonical paths even when the target is missing, following symlinks in existing
/// ancestors so an escape through `..` or a symlink is refused before any file is opened.
fn resolve_existing_ancestor(path: &Path, symlink_depth: usize) -> Result<PathBuf, String> {
    const MAX_SYMLINK_DEPTH: usize = 40;
    if symlink_depth > MAX_SYMLINK_DEPTH {
        return Err("cannot resolve path".into());
    }
    let mut current = path.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&current) {
            Ok(canonical) => {
                let mut resolved = canonical;
                for part in tail.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Ok(meta) = std::fs::symlink_metadata(&current) {
                    if meta.file_type().is_symlink() {
                        if let Ok(target) = std::fs::read_link(&current) {
                            let parent = current.parent().unwrap_or_else(|| Path::new(""));
                            let mut expanded = if target.is_absolute() {
                                target
                            } else {
                                parent.join(target)
                            };
                            for part in tail.iter().rev() {
                                expanded.push(part);
                            }
                            let normalized = lexical_normalize(&expanded);
                            return resolve_existing_ancestor(&normalized, symlink_depth + 1);
                        }
                    }
                }
                let Some(name) = current.file_name() else {
                    return Err("cannot resolve path".into());
                };
                tail.push(name.to_os_string());
                let Some(parent) = current.parent() else {
                    return Err("cannot resolve path".into());
                };
                current = parent.to_path_buf();
            }
            Err(_) => return Err("cannot resolve path".into()),
        }
    }
}
