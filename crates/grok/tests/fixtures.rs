//! Replays each recorded fixture through the Translator, the way the process task will drive it:
//! `in` frames track outstanding prompts and the interrupt flag, `out` frames are fed in order.
//! Each test asserts a recorded ACP fact (see wiki-llm/grok-protocol.md).

#![allow(clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};

use serde_json::Value;
use xade_acp::rpc::{self, Incoming};
use xade_core::{ProviderEvent, UsageTotals};
use xade_grok::Translator;

const ALL: [&str; 21] = [
    "auth",
    "bad_model",
    "bad_resume",
    "edit",
    "edit_deny",
    "interrupt",
    "interrupt_pending_permission",
    "new_only",
    "resume",
    "resume_model",
    "set_config",
    "shell_gate",
    "simple_turn",
    "steer",
    "thinking",
    "tool_allow",
    "tool_deny",
    "two_turns",
    "unknown_method",
    "user_config_mode",
    "user_config_override",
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
    outstanding: BTreeSet<u64>,
    methods: HashMap<u64, String>,
    interrupt: bool,
    events: Vec<ProviderEvent>,
    /// Ids answered by `session/prompt` responses, in order.
    prompt_results: Vec<u64>,
    /// `models.availableModels` of the latest session result.
    models: Vec<Value>,
}

impl Replay {
    fn feed(&mut self, dir: &str, frame: &Value) {
        if dir == "meta" {
            if frame.get("restart").is_some() {
                *self = Replay {
                    events: std::mem::take(&mut self.events),
                    ..Replay::default()
                };
            }
            return;
        }
        if dir == "in" {
            self.on_in(frame);
            return;
        }
        match rpc::parse_frame(frame) {
            Some(Incoming::Notification { method, params }) if method == "session/update" => {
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

    fn on_in(&mut self, frame: &Value) {
        match frame["method"].as_str() {
            Some("session/prompt") => {
                let id = frame["id"].as_u64().expect("numeric id");
                if self.outstanding.is_empty() {
                    self.interrupt = false;
                }
                self.outstanding.insert(id);
                self.methods.insert(id, "session/prompt".into());
            }
            Some("session/cancel") if !self.outstanding.is_empty() => self.interrupt = true,
            Some(m) => {
                if m == "session/resume" {
                    // The resume result carries no `sessionId`: it is the one we asked for.
                    self.session_id = frame["params"]["sessionId"]
                        .as_str()
                        .expect("sessionId")
                        .to_string();
                }
                if let Some(id) = frame["id"].as_u64() {
                    self.methods.insert(id, m.into());
                }
            }
            None => {}
        }
    }

    fn on_response(&mut self, id: &Value, result: Result<Value, rpc::RpcError>) {
        let Some(id) = id.as_u64() else { return };
        let method = self.methods.get(&id).cloned().unwrap_or_default();
        if method == "session/prompt" {
            self.outstanding.remove(&id);
            self.prompt_results.push(id);
            let last = self.outstanding.is_empty();
            let ev = match result {
                Ok(r) => self.t.on_prompt_result(&r, last, self.interrupt),
                Err(e) => self.t.on_prompt_error(&e.message, last),
            };
            self.events.extend(ev);
        } else if let Ok(r) = result {
            if method == "session/new" {
                self.session_id = r["sessionId"].as_str().expect("sessionId").to_string();
            }
            if let Some(models) = r["models"]["availableModels"].as_array() {
                self.models = models.clone();
            }
            if let Some(opts) = r["configOptions"].as_array() {
                let current = opts
                    .iter()
                    .find(|o| o["id"] == "model")
                    .and_then(|o| o["currentValue"].as_str());
                let size = self
                    .models
                    .iter()
                    .find(|m| m["modelId"].as_str() == current)
                    .and_then(|m| m["_meta"]["totalContextTokens"].as_u64())
                    .unwrap_or(0);
                self.t.set_context_window(size);
            }
        }
    }
}

fn replay(name: &str) -> Replay {
    let mut r = Replay::default();
    // Our own requests go out before their answers come in, so register methods first.
    for (dir, frame) in lines(name) {
        r.feed(&dir, &frame);
    }
    r
}

fn run(name: &str) -> Vec<ProviderEvent> {
    replay(name).events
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

/// The tool, permission and turn steps of a run, without the thinking, streaming and text tags:
/// those, and which exploring tools the model picks, differ from one recording to the next.
fn steps(ev: &[ProviderEvent]) -> Vec<String> {
    shape(ev)
        .into_iter()
        .filter(|t| t != "think" && t != "delta" && !t.starts_with("text:"))
        .collect()
}

/// The finalized assistant texts of a run.
fn texts(ev: &[ProviderEvent]) -> Vec<&str> {
    ev.iter()
        .filter_map(|e| match e {
            ProviderEvent::AssistantText { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// `_meta` of every `session/prompt` result that has one with token counts, in order.
fn prompt_metas(name: &str) -> Vec<Value> {
    let all = lines(name);
    let ids: Vec<Value> = all
        .iter()
        .filter(|(d, f)| d == "in" && f["method"] == "session/prompt")
        .map(|(_, f)| f["id"].clone())
        .collect();
    ids.iter()
        .filter_map(|id| {
            all.iter()
                .find(|(d, f)| d == "out" && f["id"] == *id && f.get("method").is_none())
                .map(|(_, f)| f["result"]["_meta"].clone())
        })
        .filter(|m| m["inputTokens"].is_u64())
        .collect()
}

fn results(ev: &[ProviderEvent]) -> Vec<(&str, &str, bool, Option<&str>)> {
    ev.iter()
        .filter_map(|e| match e {
            ProviderEvent::ToolResult {
                tool_use_id,
                output,
                is_error,
                structured_json,
            } => Some((
                tool_use_id.as_str(),
                output.as_str(),
                *is_error,
                structured_json.as_deref(),
            )),
            _ => None,
        })
        .collect()
}

/// The `result` of the first response whose request used `method`.
fn result_of(name: &str, method: &str) -> Value {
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

/// Every `meta` frame of a fixture that has `key`.
fn metas(name: &str, key: &str) -> Vec<Value> {
    lines(name)
        .into_iter()
        .filter(|(d, f)| d == "meta" && f.get(key).is_some())
        .map(|(_, f)| f)
        .collect()
}

fn permission_requests(name: &str) -> Vec<Value> {
    lines(name)
        .into_iter()
        .filter(|(d, f)| d == "out" && f["method"] == "session/request_permission")
        .map(|(_, f)| f)
        .collect()
}

fn option_values(config: &Value, id: &str) -> Vec<String> {
    config
        .as_array()
        .expect("configOptions")
        .iter()
        .find(|o| o["id"] == id)
        .expect("option")["options"]
        .as_array()
        .expect("options")
        .iter()
        .map(|o| o["value"].as_str().expect("value").to_string())
        .collect()
}

fn current(config: &Value, id: &str) -> Value {
    config
        .as_array()
        .expect("configOptions")
        .iter()
        .find(|o| o["id"] == id)
        .expect("option")["currentValue"]
        .clone()
}

#[test]
fn every_fixture_replays_and_ends_with_no_pending_text() {
    for name in ALL {
        let mut r = replay(name);
        assert!(r.t.flush_text().is_empty(), "{name}: text left unflushed");
        assert!(r.outstanding.is_empty(), "{name}: unanswered prompt");
        for (dir, frame) in lines(name) {
            if dir == "out" {
                // Nothing we recorded may be a frame we cannot even classify.
                assert!(rpc::parse_frame(&frame).is_some(), "{name}: {frame}");
            }
        }
    }
}

#[test]
fn handshake_facts() {
    let init = result_of("simple_turn", "initialize");
    let r = &init["result"];
    assert_eq!(r["protocolVersion"], 1);
    assert_eq!(r["agentCapabilities"]["loadSession"], true);
    assert!(r["agentCapabilities"]["sessionCapabilities"]["resume"].is_object());
    assert_eq!(r["agentCapabilities"]["promptCapabilities"]["image"], true);
    assert_eq!(r["_meta"]["agentVersion"], "2.0.9");
    assert_eq!(r["_meta"]["defaultAuthMethodId"], "cached_token");
    let auth: Vec<&str> = r["authMethods"]
        .as_array()
        .expect("authMethods")
        .iter()
        .map(|m| m["id"].as_str().expect("id"))
        .collect();
    assert_eq!(auth, ["cached_token", "grok.com"]);
    // `initialize` only knows the automatic model; the real catalogue arrives with `session/new`.
    let state = &r["_meta"]["modelState"];
    assert_eq!(state["currentModelId"], "default");
    assert_eq!(state["availableModels"][0]["modelId"], "default");

    let new = result_of("simple_turn", "session/new");
    let r = &new["result"];
    assert_eq!(r["sessionId"].as_str().expect("id").len(), 36);
    // Xade Code never switches modes: the permission mode is pinned with `_meta` instead.
    let modes: Vec<&str> = r["modes"]["availableModes"]
        .as_array()
        .expect("modes")
        .iter()
        .map(|m| m["id"].as_str().expect("id"))
        .collect();
    assert_eq!(modes, ["default", "plan", "ask"]);
    let ids: Vec<&str> = r["configOptions"]
        .as_array()
        .expect("configOptions")
        .iter()
        .map(|o| o["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, ["model"], "no thinking-level option on 2.x");
    assert_eq!(option_values(&r["configOptions"], "model"), ["grok-4.7"]);
    let models = &r["models"]["availableModels"];
    assert_eq!(models[0]["modelId"], "grok-4.7");
    assert_eq!(models[0]["_meta"]["totalContextTokens"], 256_000);
}

#[test]
fn the_cached_sign_in_needs_no_authenticate() {
    let all = lines("auth");
    assert!(!all
        .iter()
        .any(|(d, f)| d == "in" && f["method"] == "authenticate"));
    let new = result_of("auth", "session/new");
    assert!(new["result"]["sessionId"].is_string(), "{new}");
}

#[test]
fn session_new_alone_persists_and_resumes() {
    let resumed = result_of("new_only", "session/resume");
    assert!(resumed["result"]["configOptions"].is_array(), "{resumed}");
    // No prompt was ever sent.
    assert!(!lines("new_only")
        .iter()
        .any(|(d, f)| d == "in" && f["method"] == "session/prompt"));
}

/// `session/set_model` answers with the model state; there is no thinking-level option to set.
#[test]
fn set_model_answers_and_a_thinking_level_is_unknown() {
    let set_model = result_of("set_config", "session/set_model");
    assert_eq!(
        set_model["result"]["_meta"]["modelState"]["currentModelId"],
        "grok-4.7"
    );
    let effort = lines("resume_model")
        .into_iter()
        .find(|(d, f)| {
            d == "in"
                && f["method"] == "session/set_config_option"
                && f["params"]["configId"] == "reasoning_effort"
        })
        .map(|(_, f)| f["id"].clone())
        .expect("effort request");
    let rejected = lines("resume_model")
        .into_iter()
        .find(|(d, f)| d == "out" && f["id"] == effort && f.get("error").is_some())
        .map(|(_, f)| f)
        .expect("rejected");
    assert_eq!(rejected["error"]["code"], -32602);
    assert_eq!(
        rejected["error"]["data"],
        "unknown config option: reasoning_effort"
    );
}

#[test]
fn bad_model_is_a_recoverable_error_on_both_paths() {
    let all = lines("bad_model");
    let errors: Vec<&Value> = all
        .iter()
        .filter(|(d, f)| d == "out" && f.get("error").is_some())
        .map(|(_, f)| f)
        .collect();
    assert_eq!(errors.len(), 2);
    for e in errors {
        assert_eq!(e["error"]["code"], -32602);
        let data = e["error"]["data"].as_str().expect("data");
        assert!(
            data.starts_with("Cannot use this model: no-such-model"),
            "{data}"
        );
    }
}

#[test]
fn bad_resume_fails_with_an_internal_error_not_an_auth_error() {
    let frame = result_of("bad_resume", "session/resume");
    assert_eq!(frame["error"]["data"]["code"], "FS_NOT_FOUND");
    let Incoming::Response { result, .. } = rpc::parse_frame(&frame).expect("response") else {
        panic!("not a response");
    };
    let err = result.expect_err("resume of an unknown id fails");
    assert_eq!(err.code, -32603);
    assert_eq!(err.message, "Path not found.");
}

#[test]
fn unknown_method_is_method_not_found() {
    let f = result_of("unknown_method", "xade/no_such_method");
    assert_eq!(f["error"]["code"], -32601);
    assert!(f["error"]["message"]
        .as_str()
        .expect("message")
        .starts_with("Method not found"));
}

/// Grok's `inputTokens` includes the cache reads; ours does not.
fn new_input(meta: &Value) -> u64 {
    meta["inputTokens"].as_u64().expect("in") - meta["cachedReadTokens"].as_u64().expect("cache")
}

#[test]
fn simple_turn() {
    let ev = run("simple_turn");
    assert_eq!(steps(&ev), ["turn:ok"]);
    assert_eq!(texts(&ev), ["hello fixture"]);
    let m = &prompt_metas("simple_turn")[0];
    let u = usages(&ev)[0];
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.cache_read_tokens),
        (
            new_input(m),
            m["outputTokens"].as_u64().expect("out"),
            m["cachedReadTokens"].as_u64().expect("cache")
        )
    );
    // `_meta.totalTokens` of the result, and the model's `totalContextTokens`.
    assert_eq!(
        (u.context_tokens_used, u.context_window_max),
        (m["totalTokens"].as_u64().expect("total"), 256_000)
    );
    assert_eq!(u.cost_usd, 0.0);
}

/// `_meta.usage` of a prompt response is per turn, not cumulative.
#[test]
fn two_turns_report_per_turn_usage() {
    let ev = run("two_turns");
    assert_eq!(steps(&ev), ["turn:ok", "turn:ok"]);
    assert_eq!(texts(&ev), ["OK", "42"]);
    let m = prompt_metas("two_turns");
    let u = usages(&ev);
    for i in 0..2 {
        assert_eq!(
            (u[i].input_tokens, u[i].cache_read_tokens),
            (
                new_input(&m[i]),
                m[i]["cachedReadTokens"].as_u64().expect("cache")
            )
        );
    }
    // Per turn, not cumulative: the second turn's own figure, not the sum.
    assert!(u[1].input_tokens < u[0].input_tokens + m[1]["inputTokens"].as_u64().expect("in"));
    assert_eq!(
        u[1].context_tokens_used,
        m[1]["totalTokens"].as_u64().expect("total")
    );
}

#[test]
fn thinking_is_progress_only() {
    let ev = run("thinking");
    let s = shape(&ev);
    assert!(s.contains(&"think".to_string()), "{s:?}");
    assert_eq!(s.last().map(String::as_str), Some("turn:ok"));
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::ThinkingProgress { estimated_tokens } if *estimated_tokens > 0)));
    // The finalized text is exactly what streamed, across many chunks.
    let streamed: String = ev
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    let finalized: Vec<&str> = ev
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::AssistantText { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(finalized, [streamed.as_str()]);
    assert!(streamed.contains("not prime"));
}

/// Workspace shell commands run without a permission request in ask mode.
#[test]
fn tool_allow_runs_ungated_and_reads_the_prompt_text() {
    let ev = run("tool_allow");
    assert_eq!(steps(&ev), ["use:Bash", "result:ok", "turn:ok"]);
    let Some(ProviderEvent::ToolUse {
        tool_use_id,
        input_json,
        ..
    }) = ev
        .iter()
        .find(|e| matches!(e, ProviderEvent::ToolUse { .. }))
    else {
        panic!("no tool use");
    };
    assert!(tool_use_id.starts_with("call-"));
    assert!(input_json.contains("echo hello-fixture"));
    assert!(!input_json.contains("variant"));
    let r = results(&ev);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].0, tool_use_id);
    // A Bash result shows the command's own output, not `output_for_prompt`'s `exit: 0` framing.
    assert_eq!(r[0].1, "hello-fixture\n");
    assert!(r[0].3.expect("structured").contains(r#""content""#));
    assert!(permission_requests("tool_allow").is_empty());
}

#[test]
fn shell_gate_completed_shell_result_carries_exit_code_zero() {
    let ev = run("shell_gate");
    let codes: Vec<i64> = ev
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::ToolResult {
                is_error: false,
                structured_json: Some(json),
                ..
            } => {
                let v: Value = serde_json::from_str(json).expect("json");
                v.get(xade_core::SHELL_EXIT_CODE_KEY)
                    .and_then(Value::as_i64)
            }
            _ => None,
        })
        .collect();
    assert_eq!(codes, [0]);
}

#[test]
fn tool_deny_shows_workspace_shell_is_not_gated() {
    let ev = run("tool_deny");
    assert!(permission_requests("tool_deny").is_empty());
    assert!(!ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::PermissionRequest { .. })));
    assert_eq!(shape(&ev).last().map(String::as_str), Some("turn:ok"));
}

/// Which shell commands ask in ask mode: everything probed except a write to `/tmp`.
#[test]
fn shell_gate_asks_for_destructive_and_network_commands() {
    let counts: Vec<(String, u64)> = metas("shell_gate", "shell_gate")
        .iter()
        .map(|f| {
            (
                f["shell_gate"].as_str().expect("cmd").to_string(),
                f["permission_requests"].as_u64().expect("count"),
            )
        })
        .collect();
    assert_eq!(
        counts,
        [
            ("rm -rf ./scratch".to_string(), 1),
            ("touch /tmp/xade-gate-probe.txt".to_string(), 0),
            ("curl -sI https://example.com".to_string(), 1),
            ("git init".to_string(), 1),
            ("pip --version".to_string(), 1),
        ]
    );
}

#[test]
fn edit_asks_with_the_recorded_options_and_carries_a_diff() {
    let ev = run("edit");
    // The model may look around first (`glob`, `read_file`, `grep`); the edit itself asks.
    let st = steps(&ev);
    assert!(
        st.ends_with(&["use:Edit", "perm:Edit", "result:ok", "turn:ok"].map(String::from)),
        "{st:?}"
    );
    let Some(ProviderEvent::PermissionRequest {
        request_id,
        tool_use_id,
        input_json,
        ..
    }) = ev
        .iter()
        .find(|e| matches!(e, ProviderEvent::PermissionRequest { .. }))
    else {
        panic!("no request");
    };
    // Grok sends the integer id 0.
    assert_eq!(request_id, "0");
    assert!(tool_use_id.starts_with("call-"));
    assert!(input_json.contains("example") && !input_json.contains("variant"));
    // The mapped `Edit` input has the keys the app's diff review reads.
    let input: Value = serde_json::from_str(input_json).expect("input json");
    assert_eq!(input["old_string"], "sample");
    assert_eq!(input["new_string"], "example");
    assert!(input["file_path"]
        .as_str()
        .expect("file_path")
        .ends_with("readme.txt"));
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::ToolUse { name, .. } if name == "Edit")));
    let reqs = permission_requests("edit");
    let kinds: Vec<(&str, &str)> = reqs[0]["params"]["options"]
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
        kinds,
        [
            ("allow-edits-session", "allow_always"),
            ("allow-once", "allow_once"),
            ("reject-once", "reject_once"),
        ]
    );
    assert_eq!(reqs[0]["id"], 0);
    let r = results(&ev);
    let edit = r.last().expect("edit result");
    assert!(edit.1.ends_with("readme.txt: edited"), "{}", edit.1);
    let structured = edit.3.expect("structured");
    assert!(structured.contains(r#""type":"diff""#) && structured.contains("oldText"));
}

/// Reject: the tool fails, and the prompt ends `cancelled` / `PermissionRejected`, a normal turn.
#[test]
fn edit_deny_is_a_failed_tool_and_a_normal_turn() {
    let ev = run("edit_deny");
    let st = steps(&ev);
    assert!(
        st.ends_with(&["use:Edit", "perm:Edit", "result:err", "turn:ok"].map(String::from)),
        "{st:?}"
    );
    let r = results(&ev);
    let rejected = r.last().expect("edit result");
    assert!(rejected.1.contains("User rejected"), "{}", rejected.1);
    let prompt = result_of("edit_deny", "session/prompt");
    assert_eq!(prompt["result"]["stopReason"], "cancelled");
    assert_eq!(
        prompt["result"]["_meta"]["cancellationCategory"],
        "PermissionRejected"
    );
}

/// Cancel mid-stream: the text so far is kept, the turn is interrupted (not an error), and the
/// next prompt in the same process starts a fresh turn.
#[test]
fn interrupt_keeps_text_and_the_process_usable() {
    let ev = run("interrupt");
    assert_eq!(steps(&ev), ["turn:interrupted", "turn:ok"]);
    let said = texts(&ev);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(!said[0].is_empty(), "the text streamed so far is kept");
    assert_eq!(said[1], "still alive");
    let cancelled = result_of("interrupt", "session/prompt");
    assert_eq!(cancelled["result"]["stopReason"], "cancelled");
    assert_eq!(
        cancelled["result"]["_meta"]["cancellationCategory"],
        "MidTurnAbort"
    );
    // The cancel is a notification: no `id`.
    assert!(lines("interrupt")
        .iter()
        .any(|(d, f)| d == "in" && f["method"] == "session/cancel" && f.get("id").is_none()));
}

/// Answering `cancelled` then sending `session/cancel` ends the turn as `cancelled`; the edit is
/// never applied.
#[test]
fn interrupt_with_a_pending_permission() {
    let ev = run("interrupt_pending_permission");
    let st = steps(&ev);
    assert!(
        st.ends_with(&["use:Edit", "perm:Edit", "turn:interrupted"].map(String::from)),
        "{st:?}"
    );
    let frames = lines("interrupt_pending_permission");
    let reply = frames
        .iter()
        .find(|(d, f)| d == "in" && f["id"] == 0)
        .map(|(_, f)| f)
        .expect("reply");
    assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
}

/// A second prompt mid-turn is queued: the first resolves `end_turn`, the second runs on its own
/// and resolves later; only the last one ends our turn, and usage sums.
#[test]
fn steer_queues_the_second_prompt_and_sums_usage() {
    let r = replay("steer");
    assert_eq!(r.prompt_results.len(), 2);
    let s = shape(&r.events);
    assert_eq!(s.iter().filter(|t| *t == "turn:ok").count(), 1);
    assert!(s.last().map(String::as_str) == Some("turn:ok"));
    assert!(s
        .iter()
        .any(|t| t.starts_with("text:") && t.ends_with("BANANA")));
    let u = usages(&r.events);
    assert_eq!(u.len(), 1);
    let m = prompt_metas("steer");
    let sum = |key: &str| -> u64 { m.iter().map(|x| x["usage"][key].as_u64().expect(key)).sum() };
    assert_eq!(
        u[0].input_tokens,
        sum("inputTokens") - sum("cachedReadTokens")
    );
    assert_eq!(u[0].output_tokens, sum("outputTokens"));
    assert_eq!(u[0].cache_read_tokens, sum("cachedReadTokens"));
    assert!(lines("steer").iter().any(|(d, f)| d == "out"
        && f["method"] == "_x.ai/queue/changed"
        && f["params"]["runningText"].is_string()));
}

/// `session/resume` does not replay history, keeps the conversation and its model.
#[test]
fn resume_has_no_replay_and_keeps_context() {
    let ev = run("resume");
    assert_eq!(steps(&ev), ["turn:ok", "turn:ok"]);
    assert_eq!(texts(&ev), ["OK", "kumquat7"]);
    let all = lines("resume");
    let resume_at = all
        .iter()
        .position(|(d, f)| d == "in" && f["method"] == "session/resume")
        .expect("resume request");
    let prompt_at = all
        .iter()
        .rposition(|(d, f)| d == "in" && f["method"] == "session/prompt")
        .expect("prompt");
    for (dir, f) in &all[resume_at..prompt_at] {
        let kind = f["params"]["update"]["sessionUpdate"]
            .as_str()
            .unwrap_or("");
        assert!(
            dir != "out" || !kind.ends_with("_chunk") && kind != "tool_call",
            "replayed history: {kind}"
        );
    }
    let resumed = result_of("resume", "session/resume");
    assert!(resumed["result"]["sessionId"].is_null());
    assert_eq!(
        current(&resumed["result"]["configOptions"], "model"),
        "grok-4.7"
    );
}

/// A model the account does not offer is refused (-32602), and the resumed session keeps its own.
#[test]
fn resume_keeps_the_session_model_after_a_refused_switch() {
    let resumed = result_of("resume_model", "session/resume");
    assert_eq!(
        current(&resumed["result"]["configOptions"], "model"),
        "grok-4.7"
    );
    assert!(resumed["result"]["modes"].is_object());
}

/// A user config of `permission_mode = always-approve` or `auto` removes every permission request,
/// whatever `GROK_DEFAULT_PERMISSION_MODE` says; the legacy `yolo = true` does nothing. The last
/// legacy-`yolo` rows were rate limited by the account (no turn ran), so only the first one counts.
#[test]
fn a_user_permission_mode_bypasses_asking_without_the_ask_meta() {
    let rows: Vec<(String, bool, u64)> = metas("user_config_mode", "permission_requests")
        .iter()
        .filter(|f| f.get("GROK_DEFAULT_PERMISSION_MODE").is_some())
        .map(|f| {
            (
                f["user_config"].as_str().expect("config").to_string(),
                f["GROK_DEFAULT_PERMISSION_MODE"].is_null(),
                f["permission_requests"].as_u64().expect("count"),
            )
        })
        .collect();
    assert_eq!(rows.len(), 9);
    for (config, no_env, count) in rows {
        match config.as_str() {
            "yolo" if no_env => assert_eq!(count, 1, "{config}"),
            "yolo" => {}
            _ => assert_eq!(count, 0, "{config}"),
        }
    }
}

/// `_meta {yoloMode:false, autoMode:false}` on `session/new` and `session/resume` restores asking
/// under both bypassing configs.
#[test]
fn the_ask_meta_restores_asking_under_a_bypassing_config() {
    let rows = metas("user_config_override", "permission_requests");
    assert_eq!(rows.len(), 4);
    for f in rows {
        assert_eq!(f["permission_requests"], 1, "{f}");
    }
    let sent: Vec<Value> = lines("user_config_override")
        .into_iter()
        .filter(|(d, f)| {
            d == "in" && matches!(f["method"].as_str(), Some("session/new" | "session/resume"))
        })
        .map(|(_, f)| f["params"]["_meta"].clone())
        .collect();
    assert_eq!(sent.len(), 4);
    for m in sent {
        assert_eq!(m, serde_json::json!({"yoloMode": false, "autoMode": false}));
    }
}

#[test]
fn no_fixture_leaks_the_user_or_the_home_directory() {
    for name in ALL {
        let path = format!("{}/fixtures/{name}.ndjson", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture");
        assert!(!text.contains("/home/"), "{name}");
        assert!(!text.contains("/Users/"), "{name}");
        assert!(!text.contains("available_commands_update"), "{name}");
        for key in [
            "hostname",
            "agentId",
            "agentInstanceId",
            "subscription_tier_display",
        ] {
            for part in text.split(&format!("\"{key}\": ")).skip(1) {
                assert!(part.starts_with("\"<redacted>\""), "{name}: {key}");
            }
        }
    }
}
