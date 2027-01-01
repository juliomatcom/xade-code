//! Domain types and the provider contract. No I/O, bar the `proc` OS shims for child processes.

pub mod checks;
pub mod computer;
pub mod error;
pub mod events;
pub mod ids;
pub mod instructions;
pub mod memory;
pub mod model;
pub mod multi;
pub mod proc;
pub mod provider;
pub mod question;
pub mod schedule;
pub mod shell;
mod slug;
pub mod team;
pub mod token_rate;
pub mod tools;

pub use computer::McpSpec;
pub use error::{panic_message, unexpected_exit_message, ProviderError, CONVERSATION_IN_USE};
pub use events::{
    background_end, check_branch, is_background_result, set_background_end, set_check_branch,
    set_subagent_shell, set_tree_print, subagent_shell, tree_print, ProviderEvent, SessionCommand,
    SubagentShell, TaskEnd, BACKGROUND_END_KEY, CHECK_BRANCH_KEY, SHELL_EXIT_CODE_KEY,
    SUBAGENT_OUTPUT_MAX, SUBAGENT_SHELL_KEY, SUBAGENT_SHELL_MAX, TREE_PRINT_KEY,
};
pub use ids::{MultiSessionId, ProviderId, ScheduleId, SessionId, TeamId, WorkspaceId};
pub use memory::{
    apply_memory_op, extract_memory_tags, format_memory_preamble, parse_memory_entries,
    parse_memory_slash_cmd, split_memory_segments, MemoryApplyOutcome, MemoryEntry, MemoryMode,
    MemoryOp, MemoryRejectReason, MemoryScope, MemorySegment, MemorySlashCmd, MemoryTag,
};
pub use model::{
    cache_expired, Delivery, Effort, ImportedMessage, ImportedSession, LocalCheckRun, Message,
    ModelOption, QuotaGroup, QuotaKind, QuotaWindow, Role, RunState, RunningSession, Session,
    SessionOrigin, SessionStatus, SpawnConfig, TurnCheckRun, TurnModel, UsageTotals, Workspace,
    CACHE_TTL_SECS,
};
pub use multi::{
    assign_handles, assign_named_handles, assign_numbered_handles, assign_team_handles,
    extract_broadcasts, extract_land_tags, extract_lands, format_land_tags, is_handle_char,
    parse_user_target, resolve_targets, route_broadcast, sanitize_handle, short_model_slug,
    split_broadcast_segments, BroadcastPayload, MemberRole, MultiMemberBadge, MultiMemberSpec,
    MultiSession, Route, TargetResolution, TeamMessage, TeamMessageKind, TextSegment,
};
pub use provider::{AgentProvider, SessionHandle};
pub use schedule::{
    parse_schedule_status, strip_schedule_status, Recurrence, ScheduleStatus,
    ScheduleValidationError, ScheduledTask, ALL_DAYS, MIN_INTERVAL_MINUTES, SCHEDULED_PREAMBLE,
};
pub use shell::{
    set_shell_run, shell_run_engine, supports_shell_wiring, ShellEngine, ShellPipe, ShellPipeWire,
    ShellPlatform, ShellProxyInactiveReason, ShellProxyStatus, ShellRun, ShellRunWire, ShellStage,
    ShellStageWire, ShellWireMessage, ShellWiring, SHELL_RUN_KEY, SHELL_RUN_SCHEMA_VERSION,
    XADE_SHELL_DIR_ENV, XADE_SHELL_ORIG_OVERRIDE_ENV, XADE_SHELL_ORIG_SHELL_ENV,
    XADE_SHELL_OVERRIDE_ENV, XADE_SHELL_PORT_ENV, XADE_SHELL_SESSION_ENV, XADE_SHELL_TOKEN_ENV,
    XADE_SHELL_UNSET_VALUE,
};
pub use team::{
    clean_role, format_team_instructions, format_team_roles, format_team_roles_with_worktrees,
    join_team_instructions, lead_rule, resolve_style, role_snapshot, split_team_instructions,
    unknown_handles, validate_team, worktree_member_identity, worktree_rule, SavedTeam,
    SavedTeamMember, TeamInstructions, TeamSetup, TeamStyle, TeamValidationError, BUILT_IN_ROLES,
    LEAD_ROLE, MAX_ROLE_LEN, MAX_TEAM_NAME_LEN, WORKTREE_PREVIEW_PATH,
};
pub use token_rate::{TextWeights, TokenCounting, TokenMeter};
pub use tools::{
    check_command, check_tool_names, is_check_tool, sanitize_text, CHECK_TOOL_NAME, MCP_TOOLS_FLAG,
    SERVER_INSTRUCTIONS, TOOLS_MCP_SERVER_NAME,
};
