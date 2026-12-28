//! The `mcpServers` of `session/new`, `session/load` and `session/resume`.

use serde_json::{json, Value};
use xade_core::McpSpec;

/// Opt-in env var for testing Computer Use on ACP providers that are not yet live-verified.
pub const EXPERIMENTAL_ENV: &str = "XADE_EXPERIMENTAL_COMPUTER_USE";

/// True when `XADE_EXPERIMENTAL_COMPUTER_USE=1` is set in the environment.
pub fn experimental_computer_use() -> bool {
    std::env::var(EXPERIMENTAL_ENV).as_deref() == Ok("1")
}

/// Xade Code's MCP servers as stdio entries. ACP wants `env` as name/value pairs.
pub fn mcp_servers(computer_use: Option<&McpSpec>, tools: Option<&McpSpec>) -> Value {
    let mut entries = Vec::new();
    for spec in [computer_use, tools].into_iter().flatten() {
        let env: Vec<Value> = spec
            .env
            .iter()
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect();
        entries.push(json!({
            "name": spec.name,
            "command": spec.command.to_string_lossy(),
            "args": spec.args,
            "env": env,
        }));
    }
    Value::Array(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_has_the_stdio_shape() {
        assert_eq!(mcp_servers(None, None), json!([]));
        let computer = McpSpec {
            name: xade_core::computer::SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-computer".into()],
            env: vec![("XADE_COMPUTER_PORT".into(), "1".into())],
        };
        let tools = McpSpec {
            name: xade_core::TOOLS_MCP_SERVER_NAME.to_string(),
            command: "/apps/xade".into(),
            args: vec!["--mcp-tools".into(), "/w".into()],
            env: Vec::new(),
        };
        assert_eq!(
            mcp_servers(Some(&computer), None),
            json!([{
                "name": "xade_computer",
                "command": "/apps/xade",
                "args": ["--mcp-computer"],
                "env": [{"name": "XADE_COMPUTER_PORT", "value": "1"}],
            }])
        );
        assert_eq!(
            mcp_servers(None, Some(&tools)),
            json!([{
                "name": "xade_tools",
                "command": "/apps/xade",
                "args": ["--mcp-tools", "/w"],
                "env": [],
            }])
        );
        assert_eq!(
            mcp_servers(Some(&computer), Some(&tools)),
            json!([
                {
                    "name": "xade_computer",
                    "command": "/apps/xade",
                    "args": ["--mcp-computer"],
                    "env": [{"name": "XADE_COMPUTER_PORT", "value": "1"}],
                },
                {
                    "name": "xade_tools",
                    "command": "/apps/xade",
                    "args": ["--mcp-tools", "/w"],
                    "env": [],
                },
            ])
        );
    }
}
