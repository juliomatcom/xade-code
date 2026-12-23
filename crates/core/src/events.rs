use serde::{Deserialize, Serialize};

use crate::model::{QuotaWindow, UsageTotals};

/// Structured tool-result JSON key carrying a shell command's exit code when the provider reports
/// one. Its presence (and zero value) is what lets the result card trust an exit-free pass.
pub const SHELL_EXIT_CODE_KEY: &str = "exit_code";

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
    Error(String),
    Exited {
        code: Option<i32>,
    },
}
