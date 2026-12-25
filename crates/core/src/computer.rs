//! Computer Use as providers and the store see it: how a CLI reaches Xade Code's `computer` tool, and
//! what of a call must never be stored. The tool itself lives in `xade-computer`.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// MCP server name; providers prefix it to the tool name (Claude: `mcp__xade_computer__computer`).
pub const SERVER_NAME: &str = "xade_computer";

/// A base64 run at least this long is image data, not prose.
const DATA_RUN: usize = 512;

/// The stdio MCP server a provider process is given.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSpec {
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    /// Port, token and session of the bridge. Set as environment variables, never as arguments.
    pub env: Vec<(String, String)>,
}

impl fmt::Debug for McpSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("McpSpec")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &names)
            .finish()
    }
}

/// The tool's actions and parameters, to know a call whose provider does not name our server.
const ACTIONS: [&str; 8] = [
    "observe",
    "focus_window",
    "click",
    "drag",
    "scroll",
    "type",
    "key",
    "wait",
];
const PARAMETERS: [&str; 20] = [
    "action",
    "screenshot",
    "app",
    "title",
    "mark",
    "x",
    "y",
    "button",
    "double",
    "from_mark",
    "from_x",
    "from_y",
    "to_mark",
    "to_x",
    "to_y",
    "dx",
    "dy",
    "text",
    "combo",
    "ms",
];

pub fn is_computer_tool(name: &str) -> bool {
    name.contains(SERVER_NAME)
}

/// Whether a stored call is a `computer` one. `attached` (the session's CLI has the tool) lets
/// the input's shape decide, for CLIs whose tool names do not say which server they are.
pub fn is_computer_call(name: &str, input_json: &str, attached: bool) -> bool {
    is_computer_tool(name)
        || attached
            && serde_json::from_str::<Value>(input_json).is_ok_and(|input| has_shape(&input))
}

/// Whether a result from a session with the tool carries a screenshot, whatever its call was
/// named.
pub fn holds_screenshot(output: &str, structured_json: Option<&str>) -> bool {
    output.contains("[screenshot ") || structured_json.is_some_and(|s| s.contains("\"image/png\""))
}

fn has_shape(input: &Value) -> bool {
    let Some(object) = input.as_object() else {
        return false;
    };
    let action = object.get("action").and_then(Value::as_str);
    let ours = action.is_some_and(|a| ACTIONS.contains(&a))
        && object.keys().all(|k| PARAMETERS.contains(&k.as_str()));
    // Or wrapped by a CLI's own "call this MCP tool" tool.
    ours || ["server", "server_name", "tool_name", "name"]
        .iter()
        .any(|k| {
            object
                .get(*k)
                .and_then(Value::as_str)
                .is_some_and(is_computer_tool)
        })
}

/// A `computer` call's input as stored: typed text becomes its length.
pub fn stored_input(input_json: &str) -> String {
    let Ok(mut input @ Value::Object(_)) = serde_json::from_str::<Value>(input_json) else {
        return "{}".into();
    };
    hide_text(&mut input);
    input.to_string()
}

fn hide_text(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if let Some(text) = object.get_mut("text") {
                let chars = text.as_str().map_or(0, |t| t.chars().count());
                *text = Value::String(format!("[typed {chars} chars]"));
            }
            object.values_mut().for_each(hide_text);
        }
        Value::Array(list) => list.iter_mut().for_each(hide_text),
        _ => {}
    }
}

/// A `computer` result's text as stored: any inlined image data is cut. The tool's own text
/// already names each screenshot as `[screenshot WxH]`.
pub fn stored_output(output: &str) -> String {
    let is_data = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=');
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.len() >= DATA_RUN {
            out.push_str("[data]");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in output.chars() {
        if is_data(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_is_stored_as_its_length() {
        let stored = stored_input(r#"{"action":"type","text":"hunter2","mark":3}"#);
        assert!(!stored.contains("hunter2"), "{stored}");
        assert!(stored.contains("[typed 7 chars]"), "{stored}");
        assert!(stored.contains(r#""mark":3"#), "{stored}");
        assert_eq!(stored_input("not json hunter2"), "{}");
    }

    #[test]
    fn a_call_is_known_by_its_server_name_or_by_its_shape() {
        let typed = r#"{"action":"type","text":"pw","mark":1}"#;
        assert!(is_computer_call("xade_computer_computer", "{}", false));
        assert!(is_computer_call("xade_computer-computer", typed, false));
        assert!(is_computer_call("computer", typed, true));
        assert!(
            !is_computer_call("computer", typed, false),
            "no tool attached"
        );
        let wrapped =
            r#"{"tool_name":"xade_computer__computer","tool_input":{"action":"type","text":"pw"}}"#;
        assert!(is_computer_call("use_tool", wrapped, true));
        assert!(!stored_input(wrapped).contains("\"pw\""));
        for other in [
            r#"{"command":"ls"}"#,
            r#"{"action":"deploy"}"#,
            r#"{"action":"type","file_path":"a"}"#,
        ] {
            assert!(!is_computer_call("Bash", other, true), "{other}");
        }
    }

    #[test]
    fn image_data_is_cut_and_prose_kept() {
        let data = "iVBORw0KGgo".repeat(100);
        let text = format!("[screenshot 1280x800]\n{{\"data\":\"{data}\"}}");
        assert_eq!(
            stored_output(&text),
            "[screenshot 1280x800]\n{\"data\":\"[data]\"}"
        );
        assert_eq!(stored_output("ok; focus=Safari"), "ok; focus=Safari");
    }

    #[test]
    fn the_token_never_shows_in_debug_output() {
        let spec = McpSpec {
            name: SERVER_NAME.to_string(),
            command: "xade".into(),
            args: vec![],
            env: vec![("XADE_COMPUTER_TOKEN".into(), "secret".into())],
        };
        assert!(!format!("{spec:?}").contains("secret"));
    }

    #[test]
    fn only_our_server_matches() {
        assert!(is_computer_tool("mcp__xade_computer__computer"));
        assert!(!is_computer_tool("Bash"));
    }
}
