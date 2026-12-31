use serde::{Deserialize, Serialize};

use crate::model::{QuotaWindow, UsageTotals};
use crate::shell::ShellRun;

/// Structured tool-result JSON key carrying a shell command's exit code when the provider reports
/// one. Its presence (and zero value) is what lets the result card trust an exit-free pass.
pub const SHELL_EXIT_CODE_KEY: &str = "exit_code";

/// Tool-result JSON key holding how a background call ended, added to the stored row once known.
pub const BACKGROUND_END_KEY: &str = "xadeBackgroundEnd";

/// Tool-result JSON key holding the working-tree print of a recognized check, added once the
/// check's run is confirmed unchanged.
pub const TREE_PRINT_KEY: &str = "xadeTreePrint";

/// Tool-result JSON key holding the git branch of a recognized check's folder.
pub const CHECK_BRANCH_KEY: &str = "xadeCheckBranch";

/// Tool-result JSON key holding the shell commands a subagent ran under that call.
pub const SUBAGENT_SHELL_KEY: &str = "xadeSubagentShell";

/// One shell command a subagent ran under its parent tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentShell {
    pub command: String,
    /// Unix milliseconds.
    pub started_at: i64,
    pub is_error: bool,
    /// The end of the output, at most `SUBAGENT_OUTPUT_MAX` bytes.
    pub output: String,
    /// Whether `output` lost its beginning.
    pub cut: bool,
    /// The persisted pipeline run when the shell wrapper matched this subagent command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_run: Option<ShellRun>,
}

pub const SUBAGENT_OUTPUT_MAX: usize = 4096;
pub const SUBAGENT_SHELL_MAX: usize = 10;

/// Writes the subagent's shell runs into a tool result's payload JSON; a payload that is not an
/// object is kept, and an empty run list changes nothing.
pub fn set_subagent_shell(payload: &mut Option<String>, runs: &[SubagentShell]) {
    if runs.is_empty() {
        return;
    }
    let mut value = match payload.as_deref() {
        None => serde_json::json!({}),
        Some(json) => match serde_json::from_str::<serde_json::Value>(json) {
            Ok(value) => value,
            Err(_) => return,
        },
    };
    if let Ok(runs) = serde_json::to_value(runs) {
        if let Some(object) = value.as_object_mut() {
            object.insert(SUBAGENT_SHELL_KEY.to_string(), runs);
            *payload = Some(value.to_string());
        }
    }
}

/// The shell commands a subagent ran under a parent tool result, empty when missing or malformed.
pub fn subagent_shell(structured_json: Option<&str>) -> Vec<SubagentShell> {
    let Some(json) = structured_json else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    value
        .get(SUBAGENT_SHELL_KEY)
        .and_then(|runs| serde_json::from_value(runs.clone()).ok())
        .unwrap_or_default()
}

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

/// The stored working-tree print of a tool result, when present and well-formed.
pub fn tree_print(structured_json: Option<&str>) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(structured_json?).ok()?;
    value.get(TREE_PRINT_KEY)?.as_str().map(str::to_string)
}

/// Writes `print` into a tool result's payload JSON; a payload that is not an object is kept.
pub fn set_tree_print(payload: &mut Option<String>, print: &str) {
    let mut value = match payload.as_deref() {
        None => serde_json::json!({}),
        Some(json) => match serde_json::from_str::<serde_json::Value>(json) {
            Ok(value) => value,
            Err(_) => return,
        },
    };
    if let Some(object) = value.as_object_mut() {
        object.insert(TREE_PRINT_KEY.to_string(), print.into());
        *payload = Some(value.to_string());
    }
}

/// The stored git branch of a tool result's check folder, when present and well-formed.
pub fn check_branch(structured_json: Option<&str>) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(structured_json?).ok()?;
    value
        .get(CHECK_BRANCH_KEY)?
        .as_str()
        .map(str::to_string)
        .filter(|branch| !branch.is_empty())
}

/// Writes `branch` into a tool result's payload JSON; a payload that is not an object is kept.
pub fn set_check_branch(payload: &mut Option<String>, branch: &str) {
    let mut value = match payload.as_deref() {
        None => serde_json::json!({}),
        Some(json) => match serde_json::from_str::<serde_json::Value>(json) {
            Ok(value) => value,
            Err(_) => return,
        },
    };
    if let Some(object) = value.as_object_mut() {
        object.insert(CHECK_BRANCH_KEY.to_string(), branch.into());
        *payload = Some(value.to_string());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn run(command: &str, output: &str) -> SubagentShell {
        SubagentShell {
            command: command.into(),
            started_at: 1_795_703_528_000,
            is_error: false,
            output: output.into(),
            cut: false,
            shell_run: None,
        }
    }

    #[test]
    fn subagent_shell_round_trips() {
        let runs = vec![run("cargo test", "ok\n"), run("cargo fmt --check", "")];
        let mut payload = Some(r#"{"content":[]}"#.to_string());
        set_subagent_shell(&mut payload, &runs);
        assert_eq!(subagent_shell(payload.as_deref()), runs);
        let value: serde_json::Value = serde_json::from_str(payload.as_deref().unwrap()).unwrap();
        assert_eq!(value["content"], serde_json::json!([]));
    }

    #[test]
    fn set_subagent_shell_handles_missing_non_object_and_empty_payloads() {
        let runs = vec![run("cargo test", "ok")];
        let mut missing = None;
        set_subagent_shell(&mut missing, &runs);
        assert_eq!(subagent_shell(missing.as_deref()), runs);

        let mut array = Some("[1,2]".to_string());
        set_subagent_shell(&mut array, &runs);
        assert_eq!(array.as_deref(), Some("[1,2]"));

        let mut malformed = Some("not json".to_string());
        set_subagent_shell(&mut malformed, &runs);
        assert_eq!(malformed.as_deref(), Some("not json"));

        let mut unchanged = Some(r#"{"a":1}"#.to_string());
        set_subagent_shell(&mut unchanged, &[]);
        assert_eq!(unchanged.as_deref(), Some(r#"{"a":1}"#));
        let mut none = None;
        set_subagent_shell(&mut none, &[]);
        assert_eq!(none, None);
    }

    #[test]
    fn subagent_shell_ignores_missing_and_malformed_values() {
        assert!(subagent_shell(None).is_empty());
        assert!(subagent_shell(Some("not json")).is_empty());
        assert!(subagent_shell(Some("{}")).is_empty());
        assert!(subagent_shell(Some(r#"{"xadeSubagentShell":"bad"}"#)).is_empty());
        assert!(subagent_shell(Some(r#"{"xadeSubagentShell":[{"command":1}]}"#)).is_empty());
    }

    #[test]
    fn check_branch_and_tree_print_coexist_in_a_tool_payload() {
        let mut payload = Some(r#"{"keep":1}"#.to_string());
        assert_eq!(check_branch(payload.as_deref()), None);
        set_tree_print(&mut payload, "print");
        set_check_branch(&mut payload, "feature/x");
        assert_eq!(tree_print(payload.as_deref()).as_deref(), Some("print"));
        assert_eq!(
            check_branch(payload.as_deref()).as_deref(),
            Some("feature/x")
        );
        let value: serde_json::Value = serde_json::from_str(payload.as_deref().unwrap()).unwrap();
        assert_eq!(value["keep"], 1);

        let mut cleared = Some(r#"{"xadeCheckBranch":""}"#.to_string());
        assert_eq!(check_branch(cleared.as_deref()), None);
        set_check_branch(&mut cleared, "main");
        assert_eq!(check_branch(cleared.as_deref()).as_deref(), Some("main"));
        assert!(check_branch(Some("not json")).is_none());
        assert!(check_branch(None).is_none());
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
