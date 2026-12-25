//! Built-in validation tools as providers, the MCP server and the proof engine see them.

/// MCP server name; providers prefix it to the tool name (`mcp__xade_tools__xade_check`).
pub const TOOLS_MCP_SERVER_NAME: &str = "xade_tools";

/// The read-only check tool exposed by the built-in tools server.
pub const CHECK_TOOL_NAME: &str = "xade_check";

/// CLI flag that starts the read-only tools MCP server over stdio.
pub const MCP_TOOLS_FLAG: &str = "--mcp-tools";

/// Escapes control characters so a path, message, or command token cannot forge another line.
pub fn sanitize_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_control() {
            for escaped in ch.escape_default() {
                out.push(escaped);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn shell_quote(value: &str) -> String {
    let safe = !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/' | ':' | '@' | '%' | '+' | '=' | ',')
        });
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// The `xade check <paths>` command with each path sanitized and quoted like the `Report as:`
/// line.
pub fn check_command(paths: &[String]) -> String {
    let quoted: Vec<String> = paths
        .iter()
        .map(|path| shell_quote(&sanitize_text(path)))
        .collect();
    format!("xade check {}", quoted.join(" "))
}

/// The exact provider tool names for the built-in read-only `xade_check` tool.
pub fn check_tool_names() -> [String; 3] {
    [
        format!("mcp__{TOOLS_MCP_SERVER_NAME}__{CHECK_TOOL_NAME}"),
        format!("{TOOLS_MCP_SERVER_NAME}_{CHECK_TOOL_NAME}"),
        format!("{TOOLS_MCP_SERVER_NAME}-{CHECK_TOOL_NAME}"),
    ]
}

/// Whether `name` is one of `check_tool_names`.
pub fn is_check_tool(name: &str) -> bool {
    check_tool_names().iter().any(|tool| tool == name)
}
