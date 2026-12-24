use serde::{Deserialize, Serialize};

use crate::model::{QuotaWindow, UsageTotals};

/// Structured tool-result JSON key carrying a shell command's exit code when the provider reports
/// one. Its presence (and zero value) is what lets the result card trust an exit-free pass.
pub const SHELL_EXIT_CODE_KEY: &str = "exit_code";

/// Tool-result JSON key holding how a background call ended, added to the stored row once known.
pub const BACKGROUND_END_KEY: &str = "xadeBackgroundEnd";

/// How a background task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskEnd {
    Completed,
    Failed,
    Stopped,
}

impl TaskEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

/// Whether a tool result's structured JSON says the command went on running in the background.
pub fn is_background_result(structured_json: Option<&str>) -> bool {
    structured_json
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .as_ref()
        .and_then(|value| value.get("backgroundTaskId")?.as_str())
        .is_some_and(|id| !id.trim().is_empty())
}

/// How the background task of a stored tool result ended, once known.
pub fn background_end(structured_json: Option<&str>) -> Option<TaskEnd> {
    let value: serde_json::Value = serde_json::from_str(structured_json?).ok()?;
    let end = value.get(BACKGROUND_END_KEY)?.as_str()?;
    [TaskEnd::Completed, TaskEnd::Failed, TaskEnd::Stopped]
        .into_iter()
        .find(|known| known.as_str() == end)
}

/// Writes `end` into a tool result's payload JSON; a payload that is not an object is kept.
pub fn set_background_end(payload: &mut Option<String>, end: TaskEnd) {
    let mut value = match payload.as_deref() {
        None => serde_json::json!({}),
        Some(json) => match serde_json::from_str::<serde_json::Value>(json) {
            Ok(value) => value,
            Err(_) => return,
        },
    };
    if let Some(object) = value.as_object_mut() {
        object.insert(BACKGROUND_END_KEY.to_string(), end.as_str().into());
        *payload = Some(value.to_string());
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SessionCommand {
    SendPrompt(String),
    Interrupt,
    RespondPermission {
        request_id: String,
        allow: bool,
        /// The input the tool runs with instead of the one it asked with, as JSON (an answered
        /// `question`); providers whose tools take none ignore it.
        updated_input: Option<String>,
    },
    /// Live toggle; no respawn.
    SetAutoMode(bool),
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProviderEvent {
    Started {
        provider_session_id: String,
        model_id: String,
    },
    TextDelta(String),
    /// Streamed tool-argument JSON fragment for the live rate meter; consumed by the session
    /// actor, never stored or forwarded.
    ToolInputDelta(String),
    /// No thinking text is exposed, only a token estimate.
    ThinkingProgress {
        estimated_tokens: u64,
    },
    /// Transient progress text shown until output starts (a model loading, a prompt being read);
    /// never persisted. An empty text clears it.
    Status(String),
    /// Finalized text block.
    AssistantText {
        text: String,
    },
    ToolUse {
        tool_use_id: String,
        name: String,
        input_json: String,
    },
    ToolResult {
        tool_use_id: String,
        output: String,
        is_error: bool,
        /// Raw `tool_use_result` (originalFile, structuredPatch, ...).
        structured_json: Option<String>,
    },
    PermissionRequest {
        request_id: String,
        tool_use_id: String,
        tool_name: String,
        input_json: String,
    },
    TurnComplete {
        /// Deltas for this turn plus the current context.
        usage: UsageTotals,
        is_error: bool,
        interrupted: bool,
    },
    Quota(QuotaWindow),
    /// An event from inside a subagent (`AssistantText`, `ToolUse`, `ToolResult` or a delta).
    /// Never persisted: the transcript and the main chat hold only the main agent's turn.
    Subagent {
        parent_tool_use_id: String,
        event: Box<ProviderEvent>,
    },
    /// Background agents still running after the turn (Claude only).
    BackgroundAgents {
        running: u32,
    },
    /// The background task started by this tool call ended (Claude only).
    TaskEnded {
        tool_use_id: String,
        end: TaskEnd,
    },
    Error(String),
    Exited {
        code: Option<i32>,
    },
}
