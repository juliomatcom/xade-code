//! Replays each fixture through the Translator, the way the process task drives it: `in` frames
//! track outstanding prompts, the interrupt flag and an in-flight `session/load`, `out` frames are
//! fed in order. Each test asserts a protocol fact (see wiki-llm/copilot-protocol.md).
//!
//! Every fixture is real: `out` frames are verbatim from copilot 1.0.121, either recorded by
//! `scripts/record.py` (`bad_load`, `load_replay`, `set_config`, `signed_out`, `unknown_method`) or taken from
//! probe transcripts (`edit_shell_gate`, `env_allow_all_bypass`, `steer_cancel`), whose `in` frames
//! were regenerated and whose meta line says what is missing. Hand-written frames are in
//! `tests/fake/` only.

#![allow(clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};
use xade_acp::rpc::{self, Incoming};
use xade_copilot::Translator;
use xade_core::{ProviderEvent, UsageTotals};

const ALL: [&str; 9] = [
    "bad_load",
    "computer",
    "edit_shell_gate",
    "env_allow_all_bypass",
    "load_replay",
    "set_config",
    "signed_out",
    "steer_cancel",
    "unknown_method",
];

/// Every `{dir, frame}` line of a fixture.
fn lines(name: &str) -> Vec<(String, Value)> {
    let path = format!("{}/fixtures/{name}.ndjson", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path)
        .expect("fixture")
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).expect("line");
            (
                v["dir"].as_str().expect("dir").to_string(),
                v["frame"].clone(),
            )
        })
        .collect()
}

#[derive(Default)]
struct Replay {
    t: Translator,
    session_id: String,
    /// `session/load` was sent and not answered yet: its replayed history is dropped.
    loading: bool,
    outstanding: BTreeSet<u64>,
    methods: HashMap<u64, String>,
    interrupt: bool,
    events: Vec<ProviderEvent>,
}

impl Replay {
    fn feed(&mut self, dir: &str, frame: &Value) {
        match dir {
            "in" => self.on_in(frame),
            "out" => self.on_out(frame),
            // A partial fixture without a handshake names its session here.
            _ => {
                if let Some(id) = frame["session_id"].as_str() {
                    self.session_id = id.to_string();
                }
            }
        }
    }

    fn on_in(&mut self, frame: &Value) {
        let method = frame["method"].as_str();
        if method == Some("session/prompt") {
            if self.outstanding.is_empty() {
                self.interrupt = false;
            }
            self.outstanding
                .insert(frame["id"].as_u64().expect("numeric id"));
        } else if method == Some("session/cancel") && !self.outstanding.is_empty() {
            self.interrupt = true;
        } else if method == Some("session/load") {
            // The load result carries no `sessionId`: it is the one we asked for.
            self.loading = true;
            self.session_id = frame["params"]["sessionId"]
                .as_str()
                .expect("sessionId")
                .to_string();
        }
        if let (Some(m), Some(id)) = (method, frame["id"].as_u64()) {
            self.methods.insert(id, m.into());
        }
    }

    fn on_out(&mut self, frame: &Value) {
        match rpc::parse_frame(frame) {
            Some(Incoming::Notification { method, params }) if method == "session/update" => {
                if self.loading {
                    return;
                }
                if let Some(update) = rpc::update_for(&params, &self.session_id) {
                    self.events.extend(self.t.on_update(update));
                }
            }
            Some(Incoming::Request { id, method, params })
                if method == "session/request_permission" =>
            {
                self.events
                    .extend(self.t.on_permission_request(rpc::id_key(&id), &params));
            }
            Some(Incoming::Response { id, result }) => self.on_response(&id, result),
            _ => {}
        }
    }

    fn on_response(&mut self, id: &Value, result: Result<Value, rpc::RpcError>) {
        let Some(id) = id.as_u64() else { return };
        let method = self.methods.get(&id).cloned().unwrap_or_default();
        match method.as_str() {
            "session/prompt" => {
                self.outstanding.remove(&id);
                let last = self.outstanding.is_empty();
                let ev = match result {
                    Ok(r) => self.t.on_prompt_result(&r, last, self.interrupt),
                    Err(e) => self.t.on_prompt_error(&e.message, last),
                };
                self.events.extend(ev);
            }
            "session/load" => self.loading = false,
            "session/new" => {
                if let Ok(r) = result {
                    self.session_id = r["sessionId"].as_str().expect("sessionId").to_string();
                }
            }
            _ => {}
        }
    }
}

fn run(name: &str) -> Vec<ProviderEvent> {
    let mut r = Replay::default();
    for (dir, frame) in lines(name) {
        r.feed(&dir, &frame);
    }
    r.events
}

/// A compact view: consecutive deltas / thinking updates collapse into one tag.
fn shape(ev: &[ProviderEvent]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in ev {
        let tag = match e {
            ProviderEvent::TextDelta(_) => "delta".to_string(),
            ProviderEvent::ThinkingProgress { .. } => "think".to_string(),
            ProviderEvent::AssistantText { text } => format!("text:{text}"),
            ProviderEvent::ToolUse { name, .. } => format!("use:{name}"),
            ProviderEvent::ToolResult { is_error, .. } => {
                format!("result:{}", if *is_error { "err" } else { "ok" })
            }
            ProviderEvent::PermissionRequest { tool_name, .. } => format!("perm:{tool_name}"),
            ProviderEvent::TurnComplete {
                is_error,
                interrupted,
                ..
            } => match (is_error, interrupted) {
                (false, false) => "turn:ok".into(),
                (false, true) => "turn:interrupted".into(),
                (true, _) => "turn:error".into(),
            },
            ProviderEvent::Error(m) => format!("error:{m}"),
            other => format!("{other:?}"),
        };
        if (tag == "delta" || tag == "think") && out.last() == Some(&tag) {
            continue;
        }
        out.push(tag);
    }
    out
}

fn usages(ev: &[ProviderEvent]) -> Vec<&UsageTotals> {
    ev.iter()
        .filter_map(|e| match e {
            ProviderEvent::TurnComplete { usage, .. } => Some(usage),
            _ => None,
        })
        .collect()
}

/// The `result` (or `error`) frame answering the first request that used `method`.
fn answer_of(name: &str, method: &str) -> Value {
    let all = lines(name);
    let id = all
        .iter()
        .find(|(d, f)| d == "in" && f["method"] == method)
        .map(|(_, f)| f["id"].clone())
        .expect("request");
    all.into_iter()
        .find(|(d, f)| d == "out" && f["id"] == id && f.get("method").is_none())
        .map(|(_, f)| f)
        .expect("response")
}

fn config_option(config: &Value, id: &str) -> Value {
    config
        .as_array()
        .expect("configOptions")
        .iter()
        .find(|o| o["id"] == id)
        .unwrap_or_else(|| panic!("no {id} option"))
        .clone()
}

fn values(option: &Value) -> Vec<String> {
    option["options"]
        .as_array()
        .expect("options")
        .iter()
        .map(|o| o["value"].as_str().expect("value").to_string())
        .collect()
}

#[test]
fn every_fixture_replays_and_ends_with_no_pending_text() {
    for name in ALL {
        let ev = run(name);
        assert!(
            !matches!(ev.last(), Some(ProviderEvent::TextDelta(_))),
            "{name}: text left unflushed"
        );
    }
}

#[test]
fn the_handshake_asks_for_an_interactive_session() {
    for name in ALL.iter().filter(|n| **n != "steer_cancel") {
        let init = lines(name)
            .into_iter()
            .find(|(d, f)| d == "in" && f["method"] == "initialize")
            .expect("initialize")
            .1;
        assert_eq!(
            init["params"]["clientCapabilities"]["_meta"]["github.com/copilot"]["interactive"],
            true,
            "{name}"
        );
    }
    let init = answer_of("bad_load", "initialize")["result"].clone();
    assert_eq!(init["protocolVersion"], 1);
    assert_eq!(init["agentInfo"]["name"], "Copilot");
    assert_eq!(init["agentCapabilities"]["loadSession"], true);
    assert!(init["agentCapabilities"]["sessionCapabilities"]["close"].is_object());
    assert_eq!(init["authMethods"][0]["id"], "copilot-login");
}

#[test]
fn a_free_session_offers_mode_and_allow_all_but_no_model() {
    let new = answer_of("edit_shell_gate", "session/new");
    let cfg = &new["result"]["configOptions"];
    let ids: Vec<_> = cfg
        .as_array()
        .expect("configOptions")
        .iter()
        .map(|o| o["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, ["mode", "allow_all"], "no model, no thought_level");
    let allow_all = config_option(cfg, "allow_all");
    assert_eq!(allow_all["currentValue"], "off");
    assert_eq!(values(&allow_all), ["off", "auto", "on"]);
    let mode = config_option(cfg, "mode");
    assert!(mode["currentValue"]
        .as_str()
        .expect("mode")
        .ends_with("#agent"));
    assert_eq!(values(&mode).len(), 3);
    assert_eq!(new["result"]["sessionId"].as_str().map(str::len), Some(36));
}

#[test]
fn set_config_option_answers_with_the_new_config_options_and_notifies() {
    let all = lines("set_config");
    let answers: Vec<(Value, Value)> = all
        .iter()
        .filter(|(d, f)| d == "in" && f["method"] == "session/set_config_option")
        .map(|(_, req)| {
            let ans = all
                .iter()
                .find(|(d, f)| d == "out" && f["id"] == req["id"] && f.get("method").is_none())
                .expect("answer");
            (
                req["params"].clone(),
                ans.1["result"]["configOptions"].clone(),
            )
        })
        .collect();
    let got: Vec<_> = answers
        .iter()
        .map(|(p, cfg)| {
            let id = p["configId"].as_str().expect("configId");
            (
                id.to_string(),
                config_option(cfg, id)["currentValue"].clone(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("allow_all".to_string(), json!("auto")),
            ("allow_all".to_string(), json!("off")),
            (
                "mode".to_string(),
                json!("https://agentclientprotocol.com/protocol/session-modes#plan")
            ),
            (
                "mode".to_string(),
                json!("https://agentclientprotocol.com/protocol/session-modes#agent")
            ),
        ]
    );
    let kinds: BTreeSet<_> = all
        .iter()
        .filter(|(d, f)| d == "out" && f["method"] == "session/update")
        .map(|(_, f)| {
            f["params"]["update"]["sessionUpdate"]
                .as_str()
                .expect("kind")
                .to_string()
        })
        .collect();
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        ["config_option_update", "current_mode_update"],
        "both are ignored by the translator"
    );
    assert!(run("set_config").is_empty());
}

#[test]
fn allow_all_in_the_environment_skips_every_request_though_allow_all_reads_off() {
    // Why Xade Code removes COPILOT_ALLOW_ALL from the child: with it, `session/new` still reports
    // `allow_all: off` and an explicit `set_config_option` answers `off`, yet the shell command ran
    // with no `session/request_permission`.
    let meta = lines("env_allow_all_bypass")[0].1.clone();
    assert_eq!(meta["env"]["COPILOT_ALLOW_ALL"], "1");
    let new = answer_of("env_allow_all_bypass", "session/new");
    assert_eq!(
        config_option(&new["result"]["configOptions"], "allow_all")["currentValue"],
        "off"
    );
    let set = answer_of("env_allow_all_bypass", "session/set_config_option");
    assert_eq!(
        config_option(&set["result"]["configOptions"], "allow_all")["currentValue"],
        "off"
    );
    assert!(lines("env_allow_all_bypass")
        .iter()
        .all(|(_, f)| f["method"] != "session/request_permission"));

    let ev = run("env_allow_all_bypass");
    let steps: Vec<_> = shape(&ev)
        .into_iter()
        .filter(|t| t != "delta" && !t.starts_with("text:"))
        .collect();
    assert_eq!(steps, ["use:Bash", "result:ok", "turn:ok"]);
    let Some(ProviderEvent::ToolResult {
        output,
        structured_json,
        ..
    }) = ev
        .iter()
        .find(|e| matches!(e, ProviderEvent::ToolResult { .. }))
    else {
        panic!("no result");
    };
    assert_eq!(output, "\n<shellId: 0 completed with exit code 0>");
    let structured: Value =
        serde_json::from_str(structured_json.as_deref().expect("json")).expect("json");
    assert_eq!(structured[xade_core::SHELL_EXIT_CODE_KEY], 0);
    let u = usages(&ev)[0];
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.cache_read_tokens),
        (8313, 97, 25600)
    );
}

/// The tool, permission and turn steps of a run, without thinking, streaming and text.
fn steps(ev: &[ProviderEvent]) -> Vec<String> {
    shape(ev)
        .into_iter()
        .filter(|t| t != "think" && t != "delta" && !t.starts_with("text:"))
        .collect()
}

fn tool_use_input(ev: &[ProviderEvent], name: &str) -> Value {
    ev.iter()
        .find_map(|e| match e {
            ProviderEvent::ToolUse {
                name: n,
                input_json,
                ..
            } if n == name => Some(serde_json::from_str(input_json).expect("json")),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {name} tool use"))
}

#[test]
fn a_turn_thinks_searches_edits_and_runs_a_gated_shell_command() {
    let ev = run("edit_shell_gate");
    assert_eq!(
        steps(&ev),
        [
            "use:Finding files matching a.txt",
            "use:Grep",
            "result:ok",
            "result:ok",
            "use:Edit",
            "perm:Edit",
            "result:ok",
            "use:Bash",
            "perm:Bash",
            "result:err",
            "turn:ok"
        ]
    );
    assert!(
        shape(&ev).contains(&"think".to_string()),
        "agent_thought_chunk is progress"
    );
    let u = usages(&ev)[0];
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.cache_read_tokens),
        (8578, 203, 42496)
    );
    assert_eq!(
        (u.context_tokens_used, u.context_window_max),
        (17124, 922_000),
        "the latest usage_update"
    );
}

#[test]
fn permission_requests_have_integer_ids_three_options_and_the_tool_input() {
    let all = lines("edit_shell_gate");
    let requests: Vec<Value> = all
        .iter()
        .filter(|(d, f)| d == "out" && f["method"] == "session/request_permission")
        .map(|(_, f)| f.clone())
        .collect();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        (requests[0]["id"].clone(), requests[1]["id"].clone()),
        (json!(0), json!(1))
    );
    for r in &requests {
        let opts: Vec<_> = r["params"]["options"]
            .as_array()
            .expect("options")
            .iter()
            .map(|o| {
                (
                    o["optionId"].as_str().expect("id"),
                    o["kind"].as_str().expect("kind"),
                )
            })
            .collect();
        assert_eq!(
            opts,
            [
                ("allow_once", "allow_once"),
                ("allow_always", "allow_always"),
                ("reject_once", "reject_once")
            ]
        );
    }
    let edit = &requests[0]["params"]["toolCall"];
    assert_eq!(edit["kind"], "edit");
    assert_eq!(edit["rawInput"]["fileName"], "/tmp/xade-fixture/a.txt");
    assert!(edit["rawInput"]["diff"]
        .as_str()
        .expect("diff")
        .contains("@@ -1,2 +1,2 @@"));
    assert_eq!(edit["locations"][0]["path"], "/tmp/xade-fixture/a.txt");
    let shell = &requests[1]["params"]["toolCall"];
    assert_eq!(shell["kind"], "execute");
    assert_eq!(shell["rawInput"]["command"], "rm a.txt && test ! -e a.txt");
    // Our replies: allow_once, then reject_once.
    let replies: Vec<_> = all
        .iter()
        .filter(|(d, f)| d == "in" && f.get("method").is_none())
        .map(|(_, f)| f["result"]["outcome"]["optionId"].clone())
        .collect();
    assert_eq!(replies, [json!("allow_once"), json!("reject_once")]);
}

#[test]
fn an_edit_has_a_string_patch_input_a_diff_in_its_request_and_diff_blocks_in_its_result() {
    let ev = run("edit_shell_gate");
    // `tool_call`: rawInput is the apply_patch text itself, with no locations.
    let input = tool_use_input(&ev, "Edit");
    assert!(input["patch"]
        .as_str()
        .expect("patch")
        .starts_with("*** Begin Patch"));
    assert_eq!(input["file_path"], "a.txt");
    assert_eq!(
        input["structuredPatch"],
        json!([{"oldStart": 1, "newStart": 1, "lines": ["-hello", "+world"]}])
    );
    // The request carries the absolute path and a git diff.
    let Some(ProviderEvent::PermissionRequest { input_json, .. }) = ev.iter().find(
        |e| matches!(e, ProviderEvent::PermissionRequest { tool_name, .. } if tool_name == "Edit"),
    ) else {
        panic!("no request");
    };
    let req: Value = serde_json::from_str(input_json).expect("json");
    assert_eq!(req["file_path"], "/tmp/xade-fixture/a.txt");
    assert_eq!(
        req["structuredPatch"],
        json!([{"oldStart": 1, "newStart": 1, "lines": ["-hello", "+world", " "]}])
    );
    // The result keeps the diff block (`oldText` / `newText`).
    let Some(ProviderEvent::ToolResult { output, structured_json, .. }) = ev.iter().find(|e| {
        matches!(e, ProviderEvent::ToolResult { structured_json: Some(s), .. } if s.contains("\"diff\""))
    }) else {
        panic!("no diff result");
    };
    assert_eq!(output, "Modified 1 file(s): /tmp/xade-fixture/a.txt");
    let s: Value = serde_json::from_str(structured_json.as_deref().expect("json")).expect("json");
    assert_eq!(s["content"][0]["oldText"], "hello\n");
    assert_eq!(s["content"][0]["newText"], "world\n");
    assert!(s.get(xade_core::SHELL_EXIT_CODE_KEY).is_none());
    // The git diff in `rawOutput.detailedContent` becomes hunks, which the diff modal reads.
    assert_eq!(
        s["structuredPatch"],
        json!([{"oldStart": 1, "newStart": 1, "lines": ["-hello", "+world", " "]}])
    );
}

#[test]
fn a_search_is_grep_and_a_find_keeps_its_title() {
    let ev = run("edit_shell_gate");
    let grep = tool_use_input(&ev, "Grep");
    assert_eq!(grep["pattern"], "hello");
    assert_eq!(grep["output_mode"], "content");
    // kind `read`, no `output_mode`: not a Grep.
    let find = tool_use_input(&ev, "Finding files matching a.txt");
    assert_eq!(find["pattern"], "a.txt");
    let outputs: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::ToolResult {
                output,
                is_error: false,
                ..
            } => Some(output.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(outputs[..2], ["a.txt:1:hello", "./a.txt"]);
}

#[test]
fn a_rejected_shell_command_fails_the_tool_with_a_message_and_the_turn_ends_end_turn() {
    let all = lines("edit_shell_gate");
    let failed = all
        .iter()
        .find(|(d, f)| d == "out" && f["params"]["update"]["status"] == "failed")
        .expect("failed update")
        .1
        .clone();
    assert_eq!(failed["params"]["update"]["rawOutput"]["code"], "rejected");
    let result = answer_of("edit_shell_gate", "session/prompt");
    assert_eq!(result["result"]["stopReason"], "end_turn");
    let ev = run("edit_shell_gate");
    assert!(ev.iter().any(|e| matches!(
        e,
        ProviderEvent::ToolResult { is_error: true, output, .. } if output == "The user rejected this tool call."
    )));
    let Some(ProviderEvent::ToolUse { input_json, .. }) = ev
        .iter()
        .rev()
        .find(|e| matches!(e, ProviderEvent::ToolUse { .. }))
    else {
        panic!("no tool use");
    };
    let input: Value = serde_json::from_str(input_json).expect("json");
    assert_eq!(input["command"], "rm a.txt && test ! -e a.txt");
}

#[test]
fn load_replays_history_before_its_answer_and_none_of_it_is_surfaced() {
    let all = lines("load_replay");
    let load_at = all
        .iter()
        .position(|(d, f)| d == "in" && f["method"] == "session/load")
        .expect("load");
    let answer_at = all
        .iter()
        .position(|(d, f)| {
            d == "out" && f["id"] == all[load_at].1["id"] && f.get("method").is_none()
        })
        .expect("answer");
    let kinds = |range: &[(String, Value)]| -> Vec<String> {
        range
            .iter()
            .filter(|(_, f)| f["method"] == "session/update")
            .map(|(_, f)| {
                f["params"]["update"]["sessionUpdate"]
                    .as_str()
                    .expect("kind")
                    .to_string()
            })
            .collect()
    };
    assert_eq!(
        kinds(&all[load_at..answer_at]),
        ["user_message_chunk", "agent_message_chunk"]
    );
    assert_eq!(
        kinds(&all[answer_at..]),
        ["config_option_update"],
        "one more after the answer"
    );
    assert!(all[answer_at].1["result"].get("sessionId").is_none());
    assert!(all[answer_at].1["result"]["configOptions"].is_array());
    // The replayed update frames carry the loaded session's id.
    assert_eq!(
        all[load_at + 1].1["params"]["sessionId"],
        all[load_at].1["params"]["sessionId"]
    );
    assert!(
        run("load_replay").is_empty(),
        "no event for the replayed 'OK'"
    );
}

#[test]
fn an_unknown_session_to_load_is_32002_resource_not_found() {
    let e = answer_of("bad_load", "session/load");
    assert_eq!(e["error"]["code"], -32002);
    assert!(e["error"]["message"]
        .as_str()
        .expect("message")
        .starts_with("Resource not found: Session "));
    assert!(run("bad_load").is_empty());
}

#[test]
fn signed_out_session_new_is_32000_authentication_required() {
    // Recorded with a failing `gh` on PATH: copilot falls back to `gh auth token`.
    let e = answer_of("signed_out", "session/new");
    assert_eq!(e["error"]["code"], -32000);
    assert_eq!(e["error"]["message"], "Authentication required");
    assert!(run("signed_out").is_empty());
}

#[test]
fn an_unknown_method_is_32601() {
    let e = answer_of("unknown_method", "session/frobnicate");
    assert_eq!(e["error"]["code"], -32601);
    assert_eq!(e["error"]["data"]["method"], "session/frobnicate");
}

#[test]
fn a_steer_then_cancel_resolves_both_prompts_cancelled_without_usage_second_first() {
    let all = lines("steer_cancel");
    let cancelled: Vec<_> = all
        .iter()
        .filter(|(d, f)| d == "out" && f["result"]["stopReason"] == "cancelled")
        .map(|(_, f)| f.clone())
        .collect();
    assert_eq!(cancelled.len(), 2);
    assert!(cancelled.iter().all(|f| f["result"].get("usage").is_none()));
    assert_eq!(
        (cancelled[0]["id"].clone(), cancelled[1]["id"].clone()),
        (json!(4), json!(3)),
        "the steered prompt is answered first"
    );
    let ev = run("steer_cancel");
    assert_eq!(
        shape(&ev),
        ["turn:interrupted"],
        "one TurnComplete for two prompts"
    );
    assert_eq!(usages(&ev).len(), 1);
}

/// Recorded with `--additional-mcp-config`, which Copilot asks permission for by itself.
#[test]
fn a_computer_call_names_the_server_and_asks_permission() {
    let events = run("computer");
    assert!(events.iter().any(|e| matches!(e,
        ProviderEvent::ToolUse { name, .. } if xade_core::computer::is_computer_tool(name))));
    assert!(events
        .iter()
        .any(|e| matches!(e, ProviderEvent::PermissionRequest { .. })));
}

#[test]
fn a_paid_plan_advertises_a_model_select_and_a_thought_level_select() {
    // Verbatim `configOptions` of a paid-plan `session/new` on 1.0.125.
    use xade_copilot::models::{effort_option, model_option, Catalog};
    use xade_core::Effort;
    let raw = include_str!("../fixtures/paid_config_options.json");
    let v: Value = serde_json::from_str(raw).expect("json");
    let o = &v["configOptions"];
    let model = model_option(o).expect("model select");
    assert_eq!(
        (model["id"].as_str(), model["category"].as_str()),
        (Some("model"), Some("model"))
    );
    let effort = effort_option(o).expect("effort select");
    assert_eq!(
        (effort["id"].as_str(), effort["category"].as_str()),
        (Some("reasoning_effort"), Some("thought_level"))
    );
    let c = Catalog::from_options(o).expect("catalog");
    assert_eq!(c.models.len(), 17);
    assert_eq!(c.models[0].id, "auto", "Auto is advertised, first");
    assert_eq!(c.default_model.as_deref(), Some("claude-sonnet-5.5"));
    let current = c
        .models
        .iter()
        .find(|m| m.id == "claude-sonnet-5.5")
        .expect("current");
    assert_eq!(
        current.effort_levels,
        [
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::XHigh,
            Effort::Max
        ]
    );
    assert!(c
        .models
        .iter()
        .all(|m| !m.label.is_empty() && !m.description.is_empty()));
}
