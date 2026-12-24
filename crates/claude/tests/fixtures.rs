//! Feeds each recorded fixture's "out" frames through the Translator.

#![allow(clippy::expect_used)]

use serde_json::Value;
use std::sync::atomic::Ordering;
use xade_claude::frames::{parse_line, InFrame};
use xade_claude::Translator;
use xade_core::{ProviderEvent, QuotaKind, TaskEnd};

fn load(name: &str) -> Vec<Value> {
    let path = format!("{}/fixtures/{name}.ndjson", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).expect("fixture");
    text.lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("line"))
        .filter(|l| l["dir"] == "out")
        .map(|l| l["frame"].clone())
        .collect()
}

fn run_with(name: &str, t: &mut Translator) -> Vec<ProviderEvent> {
    load(name)
        .into_iter()
        .flat_map(|f| {
            let frame: InFrame = serde_json::from_value(f).expect("frame parses");
            t.on_frame(frame)
        })
        .collect()
}

fn run(name: &str) -> Vec<ProviderEvent> {
    run_with(name, &mut Translator::default())
}

fn turns(ev: &[ProviderEvent]) -> Vec<&ProviderEvent> {
    ev.iter()
        .filter(|e| matches!(e, ProviderEvent::TurnComplete { .. }))
        .collect()
}

#[test]
fn every_fixture_parses_without_error() {
    for name in [
        "ask_question",
        "ask_question_skip",
        "background_agent",
        "background_agent_interrupt",
        "background_bash",
        "background_agent_nested",
        "at_binary",
        "at_image",
        "at_image_outside",
        "at_mention",
        "at_mention_spaces",
        "at_pdf",
        "edit_allow",
        "init_first",
        "interrupt",
        "resume",
        "simple_turn",
        "steer",
        "thinking_summaries",
        "thinking",
        "tool_allow",
        "tool_deny",
        "two_turns",
    ] {
        let path = format!("{}/fixtures/{name}.ndjson", env!("CARGO_MANIFEST_DIR"));
        for line in std::fs::read_to_string(path).expect("fixture").lines() {
            let v: Value = serde_json::from_str(line).expect("line");
            if v["dir"] == "out" {
                parse_line(&v["frame"].to_string()).expect(name);
            }
        }
        let _ = run(name);
    }
}

#[test]
fn simple_turn() {
    let ev = run("simple_turn");
    assert!(
        matches!(&ev[0], ProviderEvent::Started { model_id, .. } if model_id.contains("haiku"))
    );
    assert!(ev.iter().any(|e| matches!(e, ProviderEvent::TextDelta(_))));
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "hello fixture")));
    let t = turns(&ev);
    assert_eq!(t.len(), 1);
    match t[0] {
        ProviderEvent::TurnComplete {
            usage,
            is_error,
            interrupted,
        } => {
            assert!(!is_error && !interrupted);
            assert!(usage.output_tokens > 0);
            assert!(usage.cost_usd > 0.0);
            assert!(usage.context_tokens_used > 0);
            assert_eq!(usage.context_window_max, 1_000_000);
        }
        _ => unreachable!(),
    }
    assert!(matches!(
        ev.last(),
        Some(ProviderEvent::TurnComplete { .. })
    ));
}

#[test]
fn two_turns() {
    let ev = run("two_turns");
    assert_eq!(turns(&ev).len(), 2);
    let starts = ev
        .iter()
        .filter(|e| matches!(e, ProviderEvent::Started { .. }))
        .count();
    assert_eq!(starts, 2);
}

/// A prompt written mid-turn is folded into that turn: two prompts in, one turn out.
#[test]
fn steer_mid_turn_prompt_ends_with_one_turn() {
    let path = format!("{}/fixtures/steer.ndjson", env!("CARGO_MANIFEST_DIR"));
    let prompts = std::fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["dir"] == "in" && v["frame"]["type"] == "user")
        .count();
    assert_eq!(prompts, 2);
    let ev = run("steer");
    assert_eq!(turns(&ev).len(), 1);
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text.contains("BANANA"))));
}

#[test]
fn tool_allow() {
    let ev = run("tool_allow");
    let reqs: Vec<&str> = ev
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::PermissionRequest { tool_name, .. } => Some(tool_name.as_str()),
            _ => None,
        })
        .collect();
    assert!(reqs.contains(&"Write"), "{reqs:?}");
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::ToolUse { name, .. } if name == "Bash")));
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::ToolInputDelta(_))));
    assert!(ev.iter().any(|e| matches!(
        e,
        ProviderEvent::ToolResult { structured_json: Some(j), .. } if j.contains("structuredPatch")
    )));
    // ToolUse precedes its PermissionRequest.
    let use_idx = ev
        .iter()
        .position(|e| matches!(e, ProviderEvent::ToolUse { name, .. } if name == "Write"))
        .expect("write tool use");
    let req_idx = ev
        .iter()
        .position(|e| matches!(e, ProviderEvent::PermissionRequest { tool_name, .. } if tool_name == "Write"))
        .expect("write request");
    assert!(use_idx < req_idx);
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text == "DONE")));
}

#[test]
fn tool_deny() {
    let ev = run("tool_deny");
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::ToolResult { is_error: true, .. })));
    assert!(matches!(
        turns(&ev)[0],
        ProviderEvent::TurnComplete {
            is_error: false,
            interrupted: false,
            ..
        }
    ));
}

/// The question tool asks through a permission request that holds the questions, and its result
/// holds what was answered.
#[test]
fn ask_question() {
    use xade_core::question;
    let ev = run("ask_question");
    let use_idx = ev
        .iter()
        .position(|e| matches!(e, ProviderEvent::ToolUse { name, .. } if name == question::TOOL))
        .expect("the question's tool use");
    let (req_idx, input) = ev
        .iter()
        .enumerate()
        .find_map(|(i, e)| match e {
            ProviderEvent::PermissionRequest {
                tool_name,
                input_json,
                ..
            } if tool_name == question::TOOL => Some((i, input_json)),
            _ => None,
        })
        .expect("the question's request");
    assert!(use_idx < req_idx);
    let questions = question::parse(input).expect("questions");
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0].header, "Color");
    assert!(!questions[0].multi_select && questions[1].multi_select);
    assert_eq!(questions[1].options.len(), 3);
    assert!(!questions[0].options[0].description.is_empty());

    let result = ev
        .iter()
        .find_map(|e| match e {
            ProviderEvent::ToolResult {
                structured_json: Some(json),
                is_error: false,
                ..
            } => Some(json),
            _ => None,
        })
        .expect("the question's result");
    assert_eq!(
        question::answers(result),
        [
            ("Which color do you prefer?".to_string(), "Blue".to_string()),
            (
                "Which sizes do you want?".to_string(),
                "Small, Medium".to_string()
            ),
        ]
    );
}

/// What the recorder sent back for the question: the input as it came plus `answers`, which is
/// what `question::answered` builds.
#[test]
fn ask_question_is_answered_with_the_input_plus_the_answers() {
    use xade_core::question;
    let path = format!(
        "{}/fixtures/ask_question.ndjson",
        env!("CARGO_MANIFEST_DIR")
    );
    let frames: Vec<Value> = std::fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("line"))
        .collect();
    let asked = frames
        .iter()
        .find(|l| l["dir"] == "out" && l["frame"]["request"]["tool_name"] == question::TOOL)
        .expect("the request");
    let sent = frames
        .iter()
        .find(|l| l["dir"] == "in" && l["frame"]["type"] == "control_response")
        .expect("the answer");
    let answers = [
        ("Which color do you prefer?".to_string(), "Blue".to_string()),
        (
            "Which sizes do you want?".to_string(),
            "Small, Medium".to_string(),
        ),
    ];
    let built = question::answered(&asked["frame"]["request"]["input"].to_string(), &answers)
        .expect("an input");
    assert_eq!(
        serde_json::from_str::<Value>(&built).expect("json"),
        sent["frame"]["response"]["response"]["updatedInput"]
    );
}

/// Allowed with the input as it came, the tool reads no answer and says so without an error.
#[test]
fn ask_question_skip() {
    let ev = run("ask_question_skip");
    let (output, json) = ev
        .iter()
        .find_map(|e| match e {
            ProviderEvent::ToolResult {
                output,
                structured_json: Some(json),
                is_error: false,
                ..
            } => Some((output, json)),
            _ => None,
        })
        .expect("the question's result");
    assert_eq!(output, "The user did not answer the questions.");
    assert!(xade_core::question::answers(json).is_empty());
}

#[test]
fn edit_allow() {
    let ev = run("edit_allow");
    assert!(ev.iter().any(
        |e| matches!(e, ProviderEvent::PermissionRequest { tool_name, input_json, .. }
            if tool_name == "Edit" && input_json.contains("old_string"))
    ));
    assert!(ev.iter().any(|e| matches!(
        e,
        ProviderEvent::ToolResult { structured_json: Some(j), .. } if j.contains("structuredPatch")
    )));
}

#[test]
fn interrupt() {
    let mut t = Translator::default();
    t.interrupt_flag().store(true, Ordering::SeqCst);
    let ev = run_with("interrupt", &mut t);
    let t = turns(&ev);
    assert_eq!(t.len(), 2);
    assert!(matches!(
        t[0],
        ProviderEvent::TurnComplete {
            is_error: false,
            interrupted: true,
            ..
        }
    ));
    assert!(matches!(
        t[1],
        ProviderEvent::TurnComplete {
            is_error: false,
            interrupted: false,
            ..
        }
    ));
    // The "[Request interrupted by user]" user text frame produces nothing.
    assert!(!ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::ToolResult { .. })));
}

#[test]
fn interrupt_without_flag_is_an_error_turn() {
    let ev = run("interrupt");
    assert!(matches!(
        turns(&ev)[0],
        ProviderEvent::TurnComplete {
            is_error: true,
            interrupted: false,
            ..
        }
    ));
}

#[test]
fn rate_limit_quota() {
    let ev = run("simple_turn");
    let q: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::Quota(q) => Some(q),
            _ => None,
        })
        .collect();
    assert!(q.len() >= 2);
    assert_eq!(q[0].kind, QuotaKind::FiveHour);
    assert_eq!(q[1].kind, QuotaKind::SevenDay);
    assert!(q[0].utilization_pct > 0.0 && q[0].utilization_pct <= 100.0);
    assert!(q[0].resets_at.is_some());
}

#[test]
fn thinking_tokens() {
    let ev = run("tool_allow");
    assert!(ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::ThinkingProgress { estimated_tokens } if *estimated_tokens > 0)));
    // Thinking blocks never become AssistantText.
    assert!(!ev
        .iter()
        .any(|e| matches!(e, ProviderEvent::AssistantText { text } if text.is_empty())));
}

#[test]
fn resume() {
    let ev = run("resume");
    assert_eq!(turns(&ev).len(), 1);
}

/// The CLI expands `@path` mentions itself: the file is read without a tool call.
#[test]
fn at_mentions_are_answered_without_a_tool_call() {
    for name in ["at_mention", "at_mention_spaces"] {
        let ev = run(name);
        assert!(
            ev.iter().any(
                |e| matches!(e, ProviderEvent::AssistantText { text } if text.contains("kumquat7"))
            ),
            "{name}: answer from the mentioned file"
        );
        assert!(
            !ev.iter()
                .any(|e| matches!(e, ProviderEvent::ToolUse { .. })),
            "{name}: no tool call"
        );
        assert_eq!(turns(&ev).len(), 1, "{name}");
    }
}

fn used_a_tool(ev: &[ProviderEvent]) -> bool {
    ev.iter()
        .any(|e| matches!(e, ProviderEvent::ToolUse { .. }))
}

/// Images are expanded by the CLI itself, inside the project and outside it.
#[test]
fn image_mentions_are_seen_without_a_tool_call() {
    for name in ["at_image", "at_image_outside"] {
        let ev = run(name);
        assert!(
            ev.iter().any(
                |e| matches!(e, ProviderEvent::AssistantText { text } if text.contains("Red"))
            ),
            "{name}: the model saw the image"
        );
        assert!(!used_a_tool(&ev), "{name}: no tool call");
    }
}

/// PDFs and binaries are not expanded: the model reaches for tools instead, which is why
/// the composer only attaches text, images and PDFs.
#[test]
fn pdf_and_binary_mentions_make_the_model_use_tools() {
    for name in ["at_pdf", "at_binary"] {
        assert!(used_a_tool(&run(name)), "{name}");
    }
}

#[test]
fn background_agents_are_counted() {
    let ev = run("background_agent");
    let first_turn = ev
        .iter()
        .position(|e| matches!(e, ProviderEvent::TurnComplete { .. }))
        .expect("turn complete");
    let count = |running: u32| {
        ev.iter().position(
            |e| matches!(e, ProviderEvent::BackgroundAgents { running: r } if *r == running),
        )
    };
    let one = count(1).expect("one running agent");
    let zero = count(0).expect("no running agent");
    assert!(one < first_turn, "running before the turn ends");
    assert!(zero > first_turn, "empty after it");
}

/// The agent hands its wait to a background shell and leaves the list; the shell names it as
/// parent, so the agent stays counted until the shell ends and the agent reports back.
#[test]
fn an_agent_waiting_on_its_own_background_task_still_counts() {
    let counts: Vec<u32> = run("background_agent_nested")
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::BackgroundAgents { running } => Some(*running),
            _ => None,
        })
        .collect();
    // The shell ends and the agent is back to report within a few milliseconds.
    assert_eq!(counts, [1, 1, 1, 0, 1, 0]);
}

#[test]
fn background_agent_interrupt_ends_with_no_agent() {
    let ev = run("background_agent_interrupt");
    assert!(matches!(
        ev.last(),
        Some(ProviderEvent::BackgroundAgents { running: 0 })
    ));
}

fn task_ends(ev: &[ProviderEvent]) -> Vec<(&str, TaskEnd)> {
    ev.iter()
        .filter_map(|e| match e {
            ProviderEvent::TaskEnded { tool_use_id, end } => Some((tool_use_id.as_str(), *end)),
            _ => None,
        })
        .collect()
}

#[test]
fn background_commands_report_how_they_ended() {
    let ev = run("background_bash");
    assert_eq!(
        task_ends(&ev),
        [
            ("toolu_0199sNAVfTUbC2EdJNVnyryr", TaskEnd::Failed),
            ("toolu_018e8iXEPq8mm9jPcqKZGVhh", TaskEnd::Completed),
        ]
    );
    assert_eq!(
        task_ends(&run("background_agent_interrupt")),
        [("toolu_01QCmBYszcWcTC2zFm9j6RH9", TaskEnd::Stopped)]
    );
    // The subagent's own shell is not the session's task.
    assert_eq!(
        task_ends(&run("background_agent")),
        [("toolu_01Ag5uNJsCUfsycBLU7U7oHu", TaskEnd::Completed)]
    );
}
