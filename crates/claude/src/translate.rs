//! Pure frame -> event translation. Holds only the state a mapping needs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::Value;
use time::OffsetDateTime;
use xade_core::{ProviderEvent, QuotaKind, QuotaWindow, TaskEnd, UsageTotals};

use crate::frames::{
    AssistantBlock, ControlRequest, InFrame, RateWindow, ResultFrame, StreamEvent, UserFrame,
};

/// How Claude Code (checked with 2.1.358) starts its error for a `--resume` of an unknown id.
const CONVERSATION_GONE: &str = "No conversation found with session ID";

#[derive(Debug, Default)]
pub struct Translator {
    /// Set by the command loop when it writes an interrupt; consumed by the next `result`.
    interrupted: Arc<AtomicBool>,
    context_tokens_used: u64,
    context_window_max: u64,
}

impl Translator {
    pub fn new(interrupted: Arc<AtomicBool>) -> Self {
        Self {
            interrupted,
            ..Self::default()
        }
    }

    /// The flag to set when an interrupt is sent.
    pub fn interrupt_flag(&self) -> Arc<AtomicBool> {
        self.interrupted.clone()
    }

    pub fn on_frame(&mut self, frame: InFrame) -> Vec<ProviderEvent> {
        match frame {
            InFrame::System(s) => match s.subtype.as_str() {
                "init" => match s.session_id {
                    Some(id) => vec![ProviderEvent::Started {
                        provider_session_id: id,
                        model_id: s.model.unwrap_or_default(),
                    }],
                    None => vec![],
                },
                "thinking_tokens" => s
                    .estimated_tokens
                    .map(|estimated_tokens| ProviderEvent::ThinkingProgress { estimated_tokens })
                    .into_iter()
                    .collect(),
                "background_tasks_changed" => {
                    // An agent waiting on its own background task leaves the list while that
                    // task (which names it as parent) runs, then comes back to report: it still
                    // counts.
                    let agents: std::collections::HashSet<&str> = s
                        .tasks
                        .iter()
                        .flatten()
                        .filter_map(|t| match &t.parent_task_id {
                            Some(parent) => Some(parent.as_str()),
                            None => (t.task_type == "local_agent").then_some(t.task_id.as_str()),
                        })
                        .collect();
                    vec![ProviderEvent::BackgroundAgents {
                        running: agents.len() as u32,
                    }]
                }
                "task_notification" if !s.owned_by_subagent => {
                    let end = match s.status.as_deref() {
                        Some("completed") => Some(TaskEnd::Completed),
                        Some("failed") => Some(TaskEnd::Failed),
                        Some("stopped") => Some(TaskEnd::Stopped),
                        _ => None,
                    };
                    s.tool_use_id
                        .zip(end)
                        .map(|(tool_use_id, end)| ProviderEvent::TaskEnded { tool_use_id, end })
                        .into_iter()
                        .collect()
                }
                _ => vec![],
            },
            InFrame::StreamEvent {
                event,
                parent_tool_use_id,
            } => {
                let events: Vec<ProviderEvent> = delta(event).into_iter().collect();
                if parent_tool_use_id.is_some()
                    && matches!(events.as_slice(), [ProviderEvent::ToolInputDelta(_)])
                {
                    vec![]
                } else {
                    wrap(parent_tool_use_id, events)
                }
            }
            InFrame::Assistant {
                message,
                parent_tool_use_id,
            } => {
                // A subagent's usage is its own context, not the session's.
                if let (Some(u), None) = (&message.usage, &parent_tool_use_id) {
                    self.context_tokens_used =
                        u.input_tokens + u.cache_read_input_tokens + u.cache_creation_input_tokens;
                }
                let events = message
                    .content
                    .into_iter()
                    .filter_map(|b| match b {
                        AssistantBlock::Text { text } => {
                            Some(ProviderEvent::AssistantText { text })
                        }
                        AssistantBlock::ToolUse { id, name, input } => {
                            Some(ProviderEvent::ToolUse {
                                tool_use_id: id,
                                name,
                                input_json: input.to_string(),
                            })
                        }
                        AssistantBlock::Thinking {} | AssistantBlock::Other => None,
                    })
                    .collect();
                wrap(parent_tool_use_id, events)
            }
            InFrame::User(u) => {
                let parent = u.parent_tool_use_id.clone();
                wrap(parent, tool_results(u))
            }
            // The answer to a `--resume` of a conversation that is gone. The process exits half a
            // second later, and that exit is the error: a turn did not end here. Emit the error
            // text so non-switched sessions keep the reason and switched sessions can suppress it
            // when restarting.
            InFrame::Result(r)
                if r.errors
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(|e| e.starts_with(CONVERSATION_GONE)) =>
            {
                let msg = r
                    .errors
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|e| e.starts_with(CONVERSATION_GONE))
                    .cloned()
                    .unwrap_or_default();
                vec![ProviderEvent::Error(msg)]
            }
            InFrame::Result(r) => vec![self.turn_complete(r)],
            InFrame::ControlRequest {
                request_id,
                request,
            } => match request {
                ControlRequest::CanUseTool {
                    tool_name,
                    input,
                    tool_use_id,
                } => vec![ProviderEvent::PermissionRequest {
                    request_id,
                    tool_use_id,
                    tool_name,
                    input_json: input.to_string(),
                }],
                ControlRequest::Other => vec![],
            },
            InFrame::RateLimitEvent { rate_limit_info } => {
                let Some(w) = rate_limit_info.unified_windows else {
                    return vec![];
                };
                [
                    (QuotaKind::FiveHour, w.five_hour),
                    (QuotaKind::SevenDay, w.seven_day),
                ]
                .into_iter()
                .filter_map(|(kind, win)| win.map(|w| ProviderEvent::Quota(quota(kind, w))))
                .collect()
            }
            InFrame::ControlResponse {} | InFrame::Unknown => vec![],
        }
    }

    fn turn_complete(&mut self, r: ResultFrame) -> ProviderEvent {
        if let Some(w) = r
            .model_usage
            .as_ref()
            .and_then(|m| m.values().next())
            .and_then(|v| v.get("contextWindow"))
            .and_then(Value::as_u64)
        {
            self.context_window_max = w;
        }
        let usage = r.usage.unwrap_or_default();
        let interrupted = self.interrupted.swap(false, Ordering::SeqCst);
        ProviderEvent::TurnComplete {
            usage: UsageTotals {
                context_tokens_used: self.context_tokens_used,
                context_window_max: self.context_window_max,
                // Claude leaves cache writes out of its input; they are not read from the cache either.
                input_tokens: usage.input_tokens + usage.cache_creation_input_tokens,
                output_tokens: usage.output_tokens,
                cache_read_tokens: usage.cache_read_input_tokens,
                cost_usd: r.total_cost_usd.unwrap_or(0.0),
            },
            is_error: r.is_error && !interrupted,
            interrupted,
        }
    }
}

fn delta(e: StreamEvent) -> Option<ProviderEvent> {
    if e.kind != "content_block_delta" {
        return None;
    }
    let d = e.delta?;
    match (d.kind.as_str(), d.text, d.partial_json) {
        ("text_delta", Some(t), _) => Some(ProviderEvent::TextDelta(t)),
        ("input_json_delta", _, Some(j)) => Some(ProviderEvent::ToolInputDelta(j)),
        _ => None,
    }
}

fn tool_results(u: UserFrame) -> Vec<ProviderEvent> {
    let Value::Array(blocks) = u.message.content else {
        return vec![];
    };
    let structured_json = u.tool_use_result.map(|v| v.to_string());
    blocks
        .into_iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        .map(|b| ProviderEvent::ToolResult {
            tool_use_id: b
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            output: result_text(b.get("content")),
            is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            structured_json: structured_json.clone(),
        })
        .collect()
}

/// Tool result content is a string or an array of `{type:"text", text}` parts.
pub(crate) fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn quota(kind: QuotaKind, w: RateWindow) -> QuotaWindow {
    QuotaWindow {
        kind,
        utilization_pct: (w.utilization * 100.0) as f32,
        resets_at: w
            .resets_at
            .and_then(|s| OffsetDateTime::from_unix_timestamp(s as i64).ok()),
    }
}

/// Marks `events` as coming from the subagent `parent`, when there is one.
fn wrap(parent: Option<String>, events: Vec<ProviderEvent>) -> Vec<ProviderEvent> {
    match parent {
        None => events,
        Some(parent_tool_use_id) => events
            .into_iter()
            .map(|e| ProviderEvent::Subagent {
                parent_tool_use_id: parent_tool_use_id.clone(),
                event: Box::new(e),
            })
            .collect(),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::frames::parse_line;

    fn feed(t: &mut Translator, line: &str) -> Vec<ProviderEvent> {
        t.on_frame(parse_line(line).expect("parse"))
    }

    #[test]
    fn subagent_frames_are_tagged_and_keep_the_session_context() {
        let mut t = Translator::default();
        let main = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":10}}}"#;
        assert!(matches!(
            feed(&mut t, main).as_slice(),
            [ProviderEvent::AssistantText { .. }]
        ));
        let sub = r#"{"type":"assistant","parent_tool_use_id":"toolu_1","message":{"content":[{"type":"text","text":"deep"}],"usage":{"input_tokens":999}}}"#;
        match feed(&mut t, sub).as_slice() {
            [ProviderEvent::Subagent {
                parent_tool_use_id,
                event,
            }] => {
                assert_eq!(parent_tool_use_id, "toolu_1");
                assert!(matches!(**event, ProviderEvent::AssistantText { .. }));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(t.context_tokens_used, 10);
    }

    #[test]
    fn tool_input_deltas_are_metered_only_for_the_main_agent() {
        let mut t = Translator::default();
        let main = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}}"#;
        assert_eq!(
            feed(&mut t, main),
            vec![ProviderEvent::ToolInputDelta(r#"{"a":"#.into())]
        );
        let sub = r#"{"type":"stream_event","parent_tool_use_id":"toolu_1","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}}"#;
        assert!(feed(&mut t, sub).is_empty());
    }

    #[test]
    fn cache_writes_count_as_input() {
        let mut t = Translator::default();
        let result = r#"{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":2,"output_tokens":5,"cache_read_input_tokens":900,"cache_creation_input_tokens":40}}"#;
        match feed(&mut t, result).as_slice() {
            [ProviderEvent::TurnComplete { usage, .. }] => {
                assert_eq!((usage.input_tokens, usage.cache_read_tokens), (42, 900));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_missing_conversation_ends_no_turn_and_any_other_error_does() {
        let mut t = Translator::default();
        let failed = |error: &str| {
            format!(
                r#"{{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["{error}"]}}"#
            )
        };
        let gone_msg =
            "No conversation found with session ID: 00000000-0000-4000-8000-000000000000";
        let gone = failed(gone_msg);
        assert!(matches!(
            feed(&mut t, &gone).as_slice(),
            [ProviderEvent::Error(m)] if m == gone_msg
        ));
        assert!(matches!(
            feed(&mut t, &failed("Overloaded")).as_slice(),
            [ProviderEvent::TurnComplete { is_error: true, .. }]
        ));
        let null_errors = r#"{"type":"result","subtype":"success","is_error":false,"errors":null}"#;
        assert!(matches!(
            feed(&mut t, null_errors).as_slice(),
            [ProviderEvent::TurnComplete {
                is_error: false,
                ..
            }]
        ));
    }

    #[test]
    fn unknown_frames_and_fields_are_skipped() {
        let mut t = Translator::default();
        assert!(feed(&mut t, r#"{"type":"brand_new","x":1}"#).is_empty());
        assert!(feed(
            &mut t,
            r#"{"type":"system","subtype":"whatever","extra":[1]}"#
        )
        .is_empty());
        assert!(feed(
            &mut t,
            r#"{"type":"control_request","request_id":"r","request":{"subtype":"future"}}"#
        )
        .is_empty());
    }

    #[test]
    fn user_text_frames_are_ignored_and_array_content_is_joined() {
        let mut t = Translator::default();
        assert!(feed(
            &mut t,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#
        )
        .is_empty());
        let ev = feed(
            &mut t,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}]},"tool_use_result":{"k":1}}"#,
        );
        assert_eq!(
            ev,
            vec![ProviderEvent::ToolResult {
                tool_use_id: "t1".into(),
                output: "a\nb".into(),
                is_error: false,
                structured_json: Some(r#"{"k":1}"#.into()),
            }]
        );
    }
}
