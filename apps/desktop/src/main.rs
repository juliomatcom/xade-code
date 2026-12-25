// A GUI app on Windows: no console window behind it. `xade::run` re-attaches the parent shell's.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A provider started us as the `computer` tool's stdio server: no window, no store, no logs.
    if let Some(code) = xade::run_tool_server() {
        std::process::exit(code);
    }
    // A provider started us as the read-only `xade_tools` MCP server: no window, no store, no logs.
    if let Some(code) = xade::run_tools_server() {
        std::process::exit(code);
    }
    // A shader view started us as its sandboxed GPU child: no window, no store, no logs.
    if let Some(code) = xade::run_sandbox_child() {
        std::process::exit(code);
    }
    // Headless validators and the Markdown formatter: no window, no store, no logs.
    if let Some(code) = xade::run_check_cli() {
        std::process::exit(code);
    }
    if let Some(code) = xade::run_fmt_cli() {
        std::process::exit(code);
    }
    xade::run()
}
