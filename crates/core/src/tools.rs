//! Built-in validation tools as providers, the MCP server and the proof engine see them.

/// MCP server name; providers prefix it to the tool name (`mcp__xade_tools__xade_check`).
pub const TOOLS_MCP_SERVER_NAME: &str = "xade_tools";

/// The read-only check tool exposed by the built-in tools server.
pub const CHECK_TOOL_NAME: &str = "xade_check";

/// CLI flag that starts the read-only tools MCP server over stdio.
pub const MCP_TOOLS_FLAG: &str = "--mcp-tools";
