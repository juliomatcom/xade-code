//! Pure ACP -> `ProviderEvent` translation. No I/O: the process task feeds it `session/update`
//! params, permission requests and `session/prompt` responses, and sends what comes back.

use std::collections::HashSet;

use serde_json::{json, Map, Value};
use xade_core::{ProviderEvent, UsageTotals};

#[derive(Debug, Default)]
pub struct Translator {
    /// Streamed assistant text not yet finalized as an `AssistantText`.
    text_buf: String,
    thought_chars: usize,
    seen_tools: HashSet<String>,
    finished_tools: HashSet<String>,
    /// `usage_update` `size` and `used`: the context window and what the conversation fills of it.
    context_size: u64,
    context_used: u64,
    /// Sum over every `session/prompt` response of the running turn (a steer adds a second one).
    turn_usage: UsageTotals,
}

impl Translator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Handles the `params.update` object of one `session/update` notification.
    pub fn on_update(&mut self, update: &Value) -> Vec<ProviderEvent> {
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut out = Vec::new();
        match kind {
            "agent_message_chunk" => {
                if let Some(text) = chunk_text(update).filter(|t| !t.is_empty()) {
                    self.text_buf.push_str(text);
                    out.push(ProviderEvent::TextDelta(text.to_string()));
                }
            }
            "agent_thought_chunk" => {
                self.flush(&mut out);
                if let Some(text) = chunk_text(update) {
                    self.thought_chars += text.chars().count();
                    out.push(ProviderEvent::ThinkingProgress {
                        estimated_tokens: (self.thought_chars / 4) as u64,
                    });
                }
            }
            "usage_update" => {
                self.context_used = u64_field(update, "used");
                self.context_size = u64_field(update, "size");
            }
            "tool_call" => {
                self.flush(&mut out);
                self.tool(update, &mut out);
            }
            "tool_call_update" => self.tool(update, &mut out),
            // `session_info_update`, `config_option_update`, `available_commands_update` (huge),
            // `user_message_chunk` and anything new.
            other => tracing::debug!(update = other, "skipped ACP update"),
        }
        out
    }

    /// Handles the params of a `session/request_permission` request that must reach the user
    /// (Auto OFF). `key` is [`xade_acp::rpc::id_key`] of the request id.
    pub fn on_permission_request(&mut self, key: String, params: &Value) -> Vec<ProviderEvent> {
        let mut out = Vec::new();
        self.flush(&mut out);
        let call = params.get("toolCall").unwrap_or(&Value::Null);
        // The request has the file path in `locations` and the diff in `rawInput`.
        self.ensure_tool_use(call, &mut out);
        out.push(ProviderEvent::PermissionRequest {
            request_id: key,
            tool_use_id: str_field(call, "toolCallId"),
            tool_name: tool_name(call),
            input_json: tool_input(call),
        });
        out
    }

    /// Handles a successful `session/prompt` response. `last` is true when no other prompt is
    /// still outstanding; `interrupted` is the caller's interrupt flag.
    pub fn on_prompt_result(
        &mut self,
        result: &Value,
        last: bool,
        interrupted: bool,
    ) -> Vec<ProviderEvent> {
        // `usage` is absent when the turn was cancelled.
        let usage = result.get("usage").unwrap_or(&Value::Null);
        // `inputTokens` includes the cache reads, which are counted apart.
        let cached = u64_field(usage, "cachedReadTokens");
        self.turn_usage.input_tokens += u64_field(usage, "inputTokens").saturating_sub(cached);
        self.turn_usage.output_tokens += u64_field(usage, "outputTokens");
        self.turn_usage.cache_read_tokens += cached;
        if !last {
            return self.flush_text();
        }
        let mut out = Vec::new();
        self.flush(&mut out);
        let stop = result
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn");
        // A rejected permission still ends `end_turn`: only a cancel is a Stop.
        let interrupted = interrupted || stop == "cancelled";
        let is_error = !interrupted && stop != "end_turn";
        if is_error {
            out.push(ProviderEvent::Error(format!("Copilot stopped: {stop}")));
        }
        out.push(self.turn_complete(is_error, interrupted));
        out
    }

    /// Handles a JSON-RPC error answering `session/prompt`.
    pub fn on_prompt_error(&mut self, msg: &str, last: bool) -> Vec<ProviderEvent> {
        let mut out = Vec::new();
        self.flush(&mut out);
        out.push(ProviderEvent::Error(msg.to_string()));
        if last {
            out.push(self.turn_complete(true, false));
        }
        out
    }

    /// Finalizes buffered text as an `AssistantText`.
    pub fn flush_text(&mut self) -> Vec<ProviderEvent> {
        let mut out = Vec::new();
        self.flush(&mut out);
        out
    }

    fn flush(&mut self, out: &mut Vec<ProviderEvent>) {
        if !self.text_buf.is_empty() {
            out.push(ProviderEvent::AssistantText {
                text: std::mem::take(&mut self.text_buf),
            });
        }
    }

    fn turn_complete(&mut self, is_error: bool, interrupted: bool) -> ProviderEvent {
        let mut usage = std::mem::take(&mut self.turn_usage);
        usage.context_tokens_used = self.context_used;
        usage.context_window_max = self.context_size;
        self.thought_chars = 0;
        ProviderEvent::TurnComplete {
            usage,
            is_error,
            interrupted,
        }
    }

    /// `tool_call` and `tool_call_update` share one shape: announce the tool once, and finish it once
    /// when its status is terminal (anything but `pending` / `in_progress`).
    fn tool(&mut self, update: &Value, out: &mut Vec<ProviderEvent>) {
        let id = str_field(update, "toolCallId");
        if id.is_empty() {
            return;
        }
        self.ensure_tool_use(update, out);
        let Some(status) = update.get("status").and_then(Value::as_str) else {
            return;
        };
        if matches!(status, "pending" | "in_progress") || self.finished_tools.contains(&id) {
            return;
        }
        self.finished_tools.insert(id.clone());
        // Text buffered here was written while the tool ran and may stop mid-word: it stays open.
        out.push(ProviderEvent::ToolResult {
            tool_use_id: id,
            output: tool_output(update),
            is_error: status != "completed",
            structured_json: structured(update),
        });
    }

    /// Emits the `ToolUse` the first time a tool call id is seen, however it first appears.
    fn ensure_tool_use(&mut self, call: &Value, out: &mut Vec<ProviderEvent>) {
        let id = str_field(call, "toolCallId");
        if id.is_empty() || !self.seen_tools.insert(id.clone()) {
            return;
        }
        self.flush(out);
        out.push(ProviderEvent::ToolUse {
            tool_use_id: id,
            name: tool_name(call),
            input_json: tool_input(call),
        });
    }
}

fn chunk_text(update: &Value) -> Option<&str> {
    update.get("content")?.get("text")?.as_str()
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn u64_field(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// The tool's name, mapped to Claude's where the app has a card for it: `kind` `edit` is Edit and
/// `execute` is Bash; a search (`rawInput` with `pattern` and `output_mode`) is Grep; anything
/// else keeps its `title`.
fn tool_name(call: &Value) -> String {
    match call.get("kind").and_then(Value::as_str) {
        Some("edit") => return "Edit".into(),
        Some("execute") => return "Bash".into(),
        _ => {}
    }
    let searches = call
        .get("rawInput")
        .is_some_and(|i| i.get("pattern").is_some() && i.get("output_mode").is_some());
    if searches {
        return "Grep".into();
    }
    let title = str_field(call, "title");
    if title.is_empty() {
        "Tool".into()
    } else {
        title
    }
}

/// The tool's input as a JSON object string. `rawInput` is an object for a shell command or a
/// search, but a plain string (the patch) on an edit's `tool_call`; a string becomes `{"patch"}` so it
/// is never dropped. An edit also gets `file_path` (from the input or `locations`) and, when its
/// diff text parses, a `structuredPatch`, which the diff review reads.
fn tool_input(call: &Value) -> String {
    let mut input = match call.get("rawInput").filter(|v| !v.is_null()) {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(patch)) => Map::from_iter([("patch".to_string(), json!(patch))]),
        Some(other) => Map::from_iter([("input".to_string(), other.clone())]),
        None => Map::new(),
    };
    if call.get("kind").and_then(Value::as_str) == Some("edit") {
        if !input.contains_key("file_path") {
            let path = input
                .get("fileName")
                .and_then(Value::as_str)
                .or_else(|| call.pointer("/locations/0/path").and_then(Value::as_str))
                .map(String::from)
                .or_else(|| {
                    input
                        .get("patch")
                        .and_then(Value::as_str)
                        .and_then(patch_path)
                });
            if let Some(path) = path {
                input.insert("file_path".into(), json!(path));
            }
        }
        let hunks = ["diff", "patch"]
            .iter()
            .filter_map(|k| input.get(*k).and_then(Value::as_str))
            .map(hunks)
            .find(|h| !h.is_empty());
        if let Some(h) = hunks {
            input.insert("structuredPatch".into(), Value::Array(h));
        }
    }
    Value::Object(input).to_string()
}

/// The shell exit code of a finished command, from its `rawOutput.contents` shell_exit entry.
fn shell_exit(update: &Value) -> Option<i64> {
    update
        .pointer("/rawOutput/contents")
        .and_then(Value::as_array)
        .and_then(|contents| {
            contents
                .iter()
                .find(|entry| entry.get("type").and_then(Value::as_str) == Some("shell_exit"))
        })
        .and_then(|entry| entry.get("exitCode"))
        .and_then(Value::as_i64)
}

/// `tool_result` JSON of a finished call: its `content`, the shell `exit_code` when present, and
/// for an edit (a `diff` block) the `structuredPatch` parsed from `rawOutput.detailedContent`,
/// the git diff the review modal reads.
fn structured(update: &Value) -> Option<String> {
    let content = update.get("content");
    let exit_code = shell_exit(update);
    if content.is_none() && exit_code.is_none() {
        return None;
    }
    let mut out = Map::new();
    if let Some(content) = content {
        out.insert("content".to_string(), content.clone());
        let has_diff = content.as_array().is_some_and(|b| {
            b.iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("diff"))
        });
        let hunks = update
            .pointer("/rawOutput/detailedContent")
            .and_then(Value::as_str)
            .map(hunks)
            .filter(|h| has_diff && !h.is_empty());
        if let Some(h) = hunks {
            out.insert("structuredPatch".into(), Value::Array(h));
        }
    }
    if let Some(code) = exit_code {
        out.insert(xade_core::SHELL_EXIT_CODE_KEY.to_string(), json!(code));
    }
    Some(Value::Object(out).to_string())
}

/// The file named by the first `*** Add|Update|Delete File: <path>` line of an `apply_patch` text.
fn patch_path(patch: &str) -> Option<String> {
    patch.lines().find_map(|l| {
        ["*** Add File:", "*** Update File:", "*** Delete File:"]
            .iter()
            .find_map(|p| l.strip_prefix(p))
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
    })
}

/// Hunks (`oldStart`, `newStart`, `lines` prefixed ' ', '-', '+') of a unified diff or an
/// `apply_patch` text. Lenient: lines outside a hunk are skipped, nothing parseable gives `[]`.
fn hunks(text: &str) -> Vec<Value> {
    fn start(header: &str, mark: char) -> u64 {
        header
            .split_whitespace()
            .find_map(|t| t.strip_prefix(mark))
            .and_then(|t| t.split(',').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(1)
    }
    fn close(cur: &mut Option<(u64, u64, Vec<String>)>, out: &mut Vec<Value>) {
        if let Some((old, new, lines)) = cur.take().filter(|(_, _, l)| !l.is_empty()) {
            out.push(json!({"oldStart": old, "newStart": new, "lines": lines}));
        }
    }
    let mut out = Vec::new();
    let mut cur: Option<(u64, u64, Vec<String>)> = None;
    let all: Vec<&str> = text.lines().collect();
    for (i, line) in all.iter().enumerate() {
        let file_header =
            line.starts_with("--- ") && all.get(i + 1).is_some_and(|n| n.starts_with("+++ "));
        if line.starts_with("@@") {
            close(&mut cur, &mut out);
            cur = Some((start(line, '-'), start(line, '+'), Vec::new()));
        } else if line.starts_with("*** ") || line.starts_with("diff ") || file_header {
            // The next file's header ends the open hunk; a new file has no `@@`: all its lines are
            // additions.
            close(&mut cur, &mut out);
            if line.starts_with("*** Add File:") {
                cur = Some((1, 1, Vec::new()));
            }
        } else if let Some((_, _, lines)) = cur.as_mut() {
            match line.chars().next() {
                Some(' ' | '-' | '+') => lines.push(line.to_string()),
                // A context line whose leading space was stripped.
                None => lines.push(" ".to_string()),
                _ => {}
            }
        }
    }
    close(&mut cur, &mut out);
    out
}

/// The text of a finished tool call. Never the raw JSON of `rawOutput`.
/// Order: `rawOutput.content`, `rawOutput.message` (a rejected call), the text blocks of
/// `content`, then `"<path>: edited"` for each diff block, else empty.
fn tool_output(update: &Value) -> String {
    let raw = update.get("rawOutput");
    for key in ["content", "message"] {
        if let Some(s) = raw
            .and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return s.to_string();
        }
    }
    if let Some(s) = raw.and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    let blocks = update
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let texts: Vec<&str> = blocks
        .iter()
        .filter_map(|b| b.get("content")?.get("text")?.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    if !texts.is_empty() {
        return texts.join("\n");
    }
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("diff"))
        .filter_map(|b| b.get("path").and_then(Value::as_str))
        .map(|p| format!("{p}: edited"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Value {
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}})
    }

    fn think(t: &str) -> Value {
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": t}})
    }

    fn shell_call(id: &str, status: &str) -> Value {
        json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "Run command", "kind": "execute",
               "status": status, "rawInput": {"command": "ls", "description": "list"}})
    }

    fn shell_done(id: &str, status: &str) -> Value {
        json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status,
               "rawOutput": {"content": "a.txt\n", "detailedContent": "a.txt\n"},
               "content": [{"type": "content", "content": {"type": "text", "text": "a.txt\n"}}]})
    }

    fn only_tool_use(ev: &[ProviderEvent]) -> (&str, &str, Value) {
        match ev {
            [ProviderEvent::ToolUse {
                name,
                input_json,
                tool_use_id,
            }] => (
                tool_use_id,
                name,
                serde_json::from_str(input_json).expect("json"),
            ),
            other => panic!("not one ToolUse: {other:?}"),
        }
    }

    #[test]
    fn a_result_arriving_mid_sentence_does_not_split_the_text() {
        let mut t = Translator::new();
        t.on_update(&shell_call("c1", "in_progress"));
        t.on_update(&text("see file:///ho"));
        let ev = t.on_update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
                                       "status": "completed"}),
        );
        assert!(
            matches!(&ev[..], [ProviderEvent::ToolResult { .. }]),
            "{ev:?}"
        );
        t.on_update(&text("me/a.rs"));
        assert_eq!(
            t.flush_text(),
            vec![ProviderEvent::AssistantText {
                text: "see file:///home/a.rs".into()
            }]
        );
    }

    #[test]
    fn text_is_flushed_before_a_tool_call_and_a_thought() {
        let mut t = Translator::new();
        assert_eq!(
            t.on_update(&text("a")),
            vec![ProviderEvent::TextDelta("a".into())]
        );
        t.on_update(&text("b"));
        let ev = t.on_update(&shell_call("c1", "in_progress"));
        assert_eq!(
            ev,
            vec![
                ProviderEvent::AssistantText { text: "ab".into() },
                ProviderEvent::ToolUse {
                    tool_use_id: "c1".into(),
                    name: "Bash".into(),
                    input_json: r#"{"command":"ls","description":"list"}"#.into(),
                },
            ]
        );
        t.on_update(&text("x"));
        let ev = t.on_update(&think("12345678"));
        assert_eq!(
            ev,
            vec![
                ProviderEvent::AssistantText { text: "x".into() },
                ProviderEvent::ThinkingProgress {
                    estimated_tokens: 2
                },
            ]
        );
    }

    #[test]
    fn thought_estimate_counts_chars_not_bytes_and_resets_each_turn() {
        let mut t = Translator::new();
        // 8 chars, 16 bytes: 2 tokens, not 4.
        assert_eq!(
            t.on_update(&think("éééééééé")),
            vec![ProviderEvent::ThinkingProgress {
                estimated_tokens: 2
            }]
        );
        t.on_prompt_result(&json!({"stopReason": "end_turn"}), true, false);
        assert_eq!(
            t.on_update(&think("abcd")),
            vec![ProviderEvent::ThinkingProgress {
                estimated_tokens: 1
            }]
        );
    }

    #[test]
    fn housekeeping_updates_are_ignored() {
        let mut t = Translator::new();
        for kind in [
            "available_commands_update",
            "config_option_update",
            "session_info_update",
            "current_mode_update",
            "user_message_chunk",
            "plan",
            "something_new",
        ] {
            assert!(
                t.on_update(
                    &json!({"sessionUpdate": kind, "content": {"type": "text", "text": "x"}})
                )
                .is_empty(),
                "{kind}"
            );
        }
        assert!(t.on_update(&json!({})).is_empty());
    }

    #[test]
    fn an_update_for_an_unseen_tool_synthesizes_its_tool_use() {
        let mut t = Translator::new();
        let ev = t.on_update(&shell_done("c9", "completed"));
        assert_eq!(ev.len(), 2);
        assert!(
            matches!(&ev[0], ProviderEvent::ToolUse { tool_use_id, name, input_json } if tool_use_id == "c9" && name == "Tool" && input_json == "{}")
        );
        assert!(
            matches!(&ev[1], ProviderEvent::ToolResult { is_error: false, output, .. } if output == "a.txt\n")
        );
        // A pending update for an unseen id announces the tool too, but finishes nothing.
        let ev = t.on_update(&shell_done("c10", "pending"));
        assert!(matches!(ev.as_slice(), [ProviderEvent::ToolUse { .. }]));
    }

    #[test]
    fn a_tool_is_announced_and_finished_once() {
        let mut t = Translator::new();
        assert_eq!(t.on_update(&shell_call("c1", "pending")).len(), 1);
        assert!(t.on_update(&shell_done("c1", "in_progress")).is_empty());
        assert_eq!(t.on_update(&shell_done("c1", "completed")).len(), 1);
        assert!(t.on_update(&shell_done("c1", "completed")).is_empty());
        assert!(t
            .on_update(&json!({"sessionUpdate": "tool_call"}))
            .is_empty());
    }

    #[test]
    fn tool_names_map_by_kind_then_search_shape_then_title() {
        let name = |c: Value| tool_name(&c);
        assert_eq!(name(json!({"kind": "edit", "title": "Edit a.txt"})), "Edit");
        assert_eq!(name(json!({"kind": "execute", "title": "x"})), "Bash");
        assert_eq!(
            name(json!({"kind": "other", "title": "Search", "rawInput":
                {"pattern": "x", "paths": ["."], "output_mode": "content", "-n": true}})),
            "Grep"
        );
        assert_eq!(
            name(json!({"kind": "other", "title": "Search", "rawInput": {"pattern": "x"}})),
            "Search"
        );
        assert_eq!(
            name(json!({"kind": "read", "title": "Viewing a.txt"})),
            "Viewing a.txt"
        );
        assert_eq!(name(json!({})), "Tool");
        // A string `rawInput` never panics the search test.
        assert_eq!(
            name(json!({"title": "p", "rawInput": "*** Begin Patch"})),
            "p"
        );
    }

    #[test]
    fn an_edit_tool_call_keeps_its_string_patch_and_names_the_file() {
        let mut t = Translator::new();
        let patch = "*** Begin Patch\n*** Update File: /w/a.txt\n@@\n-old\n+new\n*** End Patch\n";
        let ev = t.on_update(&json!({"sessionUpdate": "tool_call", "toolCallId": "e1",
            "title": "apply_patch", "kind": "edit", "status": "pending", "rawInput": patch}));
        let (_, name, input) = only_tool_use(&ev);
        assert_eq!(name, "Edit");
        assert_eq!(input["patch"], patch);
        assert_eq!(input["file_path"], "/w/a.txt");
        assert_eq!(
            input["structuredPatch"],
            json!([{"oldStart": 1, "newStart": 1, "lines": ["-old", "+new"]}])
        );
    }

    #[test]
    fn an_edit_file_path_prefers_the_input_then_locations_then_the_patch() {
        let call = |raw: Value, locations: Value| {
            let v: Value = serde_json::from_str(&tool_input(&json!({"kind": "edit",
                "rawInput": raw, "locations": locations})))
            .expect("json");
            v["file_path"].clone()
        };
        assert_eq!(
            call(
                json!({"fileName": "/a", "diff": ""}),
                json!([{"path": "/l"}])
            ),
            "/a"
        );
        assert_eq!(call(json!("x"), json!([{"path": "/l"}])), "/l");
        assert_eq!(call(json!("*** Add File: /p\n+x"), json!([])), "/p");
        assert_eq!(call(json!("x"), Value::Null), Value::Null);
    }

    #[test]
    fn a_unified_diff_becomes_hunks_and_junk_becomes_none() {
        let diff = "--- a/f\n+++ b/f\n@@ -3,2 +3,2 @@\n ctx\n-old\n+new\n\\ No newline\n\n@@ -10 +10,2 @@\n x\n+y\n";
        assert_eq!(
            hunks(diff),
            vec![
                json!({"oldStart": 3, "newStart": 3, "lines": [" ctx", "-old", "+new", " "]}),
                json!({"oldStart": 10, "newStart": 10, "lines": [" x", "+y"]}),
            ]
        );
        let add = "*** Begin Patch\n*** Add File: n.txt\n+a\n+b\n*** End Patch";
        assert_eq!(
            hunks(add),
            vec![json!({"oldStart": 1, "newStart": 1, "lines": ["+a", "+b"]})]
        );
        assert!(hunks("just some text\nwith lines").is_empty());
        assert!(hunks("").is_empty());
        assert!(hunks("@@ -1 +1 @@\n").is_empty());
    }

    #[test]
    fn a_second_file_header_closes_the_open_hunk() {
        let diff = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b b/b\nindex 1..2\n--- a/b\n+++ b/b\n@@ -5 +5 @@\n-p\n+q\n";
        assert_eq!(
            hunks(diff),
            vec![
                json!({"oldStart": 1, "newStart": 1, "lines": ["-x", "+y"]}),
                json!({"oldStart": 5, "newStart": 5, "lines": ["-p", "+q"]}),
            ]
        );
    }

    #[test]
    fn a_non_object_non_string_input_is_wrapped_and_nothing_is_dropped() {
        let v: Value =
            serde_json::from_str(&tool_input(&json!({"rawInput": [1, 2]}))).expect("json");
        assert_eq!(v, json!({"input": [1, 2]}));
        assert_eq!(tool_input(&json!({"rawInput": null})), "{}");
        assert_eq!(tool_input(&json!({})), "{}");
    }

    #[test]
    fn the_permission_request_for_an_edit_carries_the_diff_and_path() {
        let mut t = Translator::new();
        t.on_update(&text("I will edit."));
        let params = json!({"sessionId": "s", "toolCall": {
            "toolCallId": "e1", "title": "Edit a.txt", "kind": "edit", "status": "pending",
            "rawInput": {"fileName": "/w/a.txt", "diff": "@@ -1 +1 @@\n-hi\n+hello\n"},
            "locations": [{"path": "/w/a.txt"}]},
            "options": [{"optionId": "allow_once", "name": "Allow", "kind": "allow_once"}]});
        let ev = t.on_permission_request("0".into(), &params);
        assert_eq!(ev.len(), 3, "{ev:?}");
        assert!(matches!(&ev[0], ProviderEvent::AssistantText { text } if text == "I will edit."));
        assert!(matches!(&ev[1], ProviderEvent::ToolUse { name, .. } if name == "Edit"));
        let ProviderEvent::PermissionRequest {
            request_id,
            tool_use_id,
            tool_name,
            input_json,
        } = &ev[2]
        else {
            panic!("not a request: {:?}", ev[2]);
        };
        assert_eq!(
            (
                request_id.as_str(),
                tool_use_id.as_str(),
                tool_name.as_str()
            ),
            ("0", "e1", "Edit")
        );
        let input: Value = serde_json::from_str(input_json).expect("json");
        assert_eq!(input["file_path"], "/w/a.txt");
        assert_eq!(
            input["structuredPatch"][0]["lines"],
            json!(["-hi", "+hello"])
        );
    }

    #[test]
    fn a_completed_edit_keeps_its_diff_blocks() {
        let mut t = Translator::new();
        let diff =
            json!([{"type": "diff", "path": "/w/a.txt", "oldText": "hi", "newText": "hello"}]);
        let ev = t.on_update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "e1",
            "kind": "edit", "status": "completed", "content": diff,
            "rawOutput": {"content": "", "detailedContent": "diff"}}),
        );
        let Some(ProviderEvent::ToolResult {
            output,
            is_error,
            structured_json,
            ..
        }) = ev.last()
        else {
            panic!("no result: {ev:?}");
        };
        assert!(!is_error);
        assert_eq!(output, "/w/a.txt: edited");
        let s: Value =
            serde_json::from_str(structured_json.as_deref().expect("json")).expect("json");
        assert_eq!(s["content"], diff);
    }

    #[test]
    fn tool_output_order_and_failure_status() {
        let out = |u: Value| tool_output(&u);
        assert_eq!(
            out(json!({"rawOutput": {"content": "a", "message": "m"}})),
            "a"
        );
        // A rejected call: `rawOutput` has a message and a code, no content.
        assert_eq!(
            out(
                json!({"rawOutput": {"message": "The user rejected this tool call.", "code": "rejected"}})
            ),
            "The user rejected this tool call."
        );
        assert_eq!(out(json!({"rawOutput": "denied"})), "denied");
        assert_eq!(
            out(
                json!({"content": [{"type": "content", "content": {"type": "text", "text": "t"}}]})
            ),
            "t"
        );
        assert_eq!(out(json!({"rawOutput": {"content": ""}})), "");
        let mut t = Translator::new();
        let ev = t.on_update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "r1",
            "kind": "execute", "status": "failed",
            "rawOutput": {"message": "The user rejected this tool call.", "code": "rejected"}}),
        );
        assert!(matches!(
            ev.last(),
            Some(ProviderEvent::ToolResult { is_error: true, output, .. }) if output == "The user rejected this tool call."
        ));
    }

    #[test]
    fn a_turn_ends_with_usage_and_the_context_from_usage_update() {
        let mut t = Translator::new();
        t.on_update(&json!({"sessionUpdate": "usage_update", "used": 1234, "size": 128000}));
        t.on_update(&text("hi"));
        let ev = t.on_prompt_result(
            &json!({"stopReason": "end_turn", "usage": {"inputTokens": 100, "outputTokens": 7,
                "totalTokens": 107, "thoughtTokens": 3, "cachedReadTokens": 40, "cachedWriteTokens": 0}}),
            true,
            false,
        );
        let usage = UsageTotals {
            context_tokens_used: 1234,
            context_window_max: 128_000,
            input_tokens: 60,
            output_tokens: 7,
            cache_read_tokens: 40,
            cost_usd: 0.0,
        };
        assert_eq!(
            ev,
            vec![
                ProviderEvent::AssistantText { text: "hi".into() },
                ProviderEvent::TurnComplete {
                    usage,
                    is_error: false,
                    interrupted: false
                },
            ]
        );
    }

    #[test]
    fn a_cancelled_turn_has_no_usage_and_is_an_interrupt() {
        let mut t = Translator::new();
        let ev = t.on_prompt_result(&json!({"stopReason": "cancelled"}), true, false);
        assert_eq!(
            ev,
            vec![ProviderEvent::TurnComplete {
                usage: UsageTotals::default(),
                is_error: false,
                interrupted: true
            }]
        );
        // The caller's flag alone also marks it (a cancel that raced a normal end).
        let ev = t.on_prompt_result(&json!({"stopReason": "end_turn"}), true, true);
        assert!(matches!(
            ev.as_slice(),
            [ProviderEvent::TurnComplete {
                interrupted: true,
                is_error: false,
                ..
            }]
        ));
    }

    #[test]
    fn another_stop_reason_is_an_error_and_a_prompt_error_completes_the_turn() {
        let mut t = Translator::new();
        let ev = t.on_prompt_result(&json!({"stopReason": "refusal"}), true, false);
        assert_eq!(
            ev[0],
            ProviderEvent::Error("Copilot stopped: refusal".into())
        );
        assert!(matches!(
            ev[1],
            ProviderEvent::TurnComplete {
                is_error: true,
                interrupted: false,
                ..
            }
        ));
        let ev = t.on_prompt_error("boom", true);
        assert_eq!(ev[0], ProviderEvent::Error("boom".into()));
        assert!(matches!(
            ev[1],
            ProviderEvent::TurnComplete { is_error: true, .. }
        ));
        // A steered prompt that is not the last one completes nothing.
        assert_eq!(t.on_prompt_error("x", false).len(), 1);
    }

    #[test]
    fn a_steer_sums_usage_and_completes_once() {
        let mut t = Translator::new();
        t.on_update(&text("first"));
        let ev = t.on_prompt_result(
            &json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 1}}),
            false,
            false,
        );
        assert_eq!(
            ev,
            vec![ProviderEvent::AssistantText {
                text: "first".into()
            }]
        );
        let ev = t.on_prompt_result(
            &json!({"stopReason": "end_turn", "usage": {"inputTokens": 20, "outputTokens": 2}}),
            true,
            false,
        );
        let Some(ProviderEvent::TurnComplete { usage, .. }) = ev.last() else {
            panic!("no turn: {ev:?}");
        };
        assert_eq!((usage.input_tokens, usage.output_tokens), (30, 3));
        // The next turn starts from zero.
        let ev = t.on_prompt_result(&json!({"stopReason": "end_turn"}), true, false);
        assert!(
            matches!(&ev[..], [ProviderEvent::TurnComplete { usage, .. }] if usage.input_tokens == 0)
        );
    }
}
