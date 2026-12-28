//! Multi-session team state, preambles, and broadcast queueing/routing helpers.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;

use time::OffsetDateTime;
use tokio::sync::{watch, OnceCell};
use xade_core::{
    Delivery, MultiSession, MultiSessionId, ProviderId, SessionId, SessionStatus, UsageTotals,
};

use crate::turn_files::Snapshot;

/// One working-tree snapshot shared by every member woken by the same send or wave.
pub(crate) type WaveSnapshot = Arc<OnceCell<Option<Arc<Snapshot>>>>;

pub(crate) fn wave_snapshot() -> WaveSnapshot {
    Arc::new(OnceCell::new())
}

/// Signal sent from a multi-session member's `SessionActor` back to `SessionManager`.
pub(crate) enum MemberSignal {
    Status {
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        dispatch_seq: u64,
        status: SessionStatus,
        snapshot: Option<MemberSnapshot>,
    },
    /// Background agents running changed while the actor kept its status.
    Background {
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        running: u32,
    },
    /// A manager-spawned lazy context refresh finished; `Ok` means the snapshot file is written.
    Refreshed {
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        run: u64,
        result: Result<(), String>,
    },
    AssistantText {
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        text: String,
        created_at: OffsetDateTime,
    },
    /// A broadcast arrived at the actor after the actor left `Idle`: put it back at the front of
    /// the member's queue unless superseded by an interrupt (`epoch`).
    BroadcastDeferred {
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        epoch: u64,
        batch: Vec<PendingBroadcast>,
    },
    /// A user prompt arrived while the actor was in `NeedsApproval`: re-queue at the front of
    /// `queued_user` unless superseded by an interrupt (`epoch`).
    UserDeferred {
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        epoch: u64,
        msg: PendingUserMsg,
    },
    /// The workspace change digest for the turn that just emitted broadcasts; attached to the
    /// sender's held broadcasts before its `Status(Idle)` arrives.
    WorkspaceDigest {
        multi_id: MultiSessionId,
        generation: u64,
        session_id: SessionId,
        digest: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct PendingBroadcast {
    /// The Team feed message this broadcast was emitted as.
    pub team_message_id: uuid::Uuid,
    pub sender_handle: String,
    /// Canonical handles it was addressed to; empty for the whole team.
    pub targets: Vec<String>,
    pub content: String,
    /// Workspace change digest from the sender's turn, shown only in the recipient prompt.
    pub digest: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingUserMsg {
    /// The Team feed message this prompt was sent as.
    pub team_message_id: uuid::Uuid,
    pub text: String,
    pub context: Option<String>,
}

/// What the actor last knew that the manager needs for lazy-refresh decisions.
#[derive(Debug, Clone)]
pub(crate) struct MemberSnapshot {
    pub provider_session_id: Option<String>,
    pub usage: UsageTotals,
    pub background: u32,
}

/// A dispatch held while the member's lazy context refresh runs.
pub(crate) enum PendingDispatch {
    User {
        team_message_id: uuid::Uuid,
        text: String,
        delivery: Option<Delivery>,
        context: Option<String>,
        dispatch_seq: u64,
        epoch: u64,
    },
    Broadcast {
        batch: Vec<PendingBroadcast>,
        dispatch_seq: u64,
        epoch: u64,
    },
}

pub(crate) struct RefreshState {
    pub run: u64,
    pub cancel: watch::Sender<bool>,
    pub old_provider_session_id: String,
    pub pending: PendingDispatch,
}

pub(crate) struct TeamMember {
    pub session_id: SessionId,
    pub handle: String,
    pub provider_id: ProviderId,
    pub model_id: String,
    pub status: SessionStatus,
    /// Monotonic counter bumped on every dispatch to this member so stale `Idle` signals from
    /// an earlier turn cannot prematurely drain queues after a newer send/steer.
    pub dispatch_seq: u64,
    /// Monotonic counter bumped on `Interrupt` / `InterruptMultiAll` so late `BroadcastDeferred`
    /// / `UserDeferred` signals from before the interrupt are discarded.
    pub interrupt_epoch: u64,
    /// Suppresses broadcast emission while an interrupted turn unwinds until it reaches `Idle`.
    pub suppress_broadcasts: bool,
    /// Steers this member emitted during its current turn; caps runaway agent-to-agent steering.
    pub turn_steers: u32,
    pub queued_user: VecDeque<PendingUserMsg>,
    pub queued_broadcasts: VecDeque<PendingBroadcast>,
    /// Broadcasts emitted this turn, delivered to teammates only when the turn ends.
    pub held: Vec<PendingBroadcast>,
    /// Last message timestamp on open, then each accepted `Idle` (never `sessions.updated_at`).
    pub last_active: Option<OffsetDateTime>,
    pub provider_session_id: Option<String>,
    pub context_tokens_used: u64,
    pub context_window_max: u64,
    pub background: u32,
    /// The lazy context refresh in progress, if any, with the dispatch waiting for it.
    pub refresh: Option<RefreshState>,
    /// A refresh failed on this open team; do not retry it until the team is reopened.
    pub refresh_failed: bool,
    /// Old provider conversation to delete after the refreshed session's first output.
    pub stale_provider_session: Option<String>,
}

pub(crate) struct TeamState {
    pub multi: MultiSession,
    /// Unique per open instance of this multi-session so late signals from a closing actor cannot
    /// poison a newly reopened instance.
    pub generation: u64,
    pub members: Vec<TeamMember>,
    pub next_team_seq: i64,
    pub consecutive_hops: u32,
    pub broadcasts_paused: bool,
    /// Last set of waiting Team feed message ids sent to the UI; `None` before the first sync.
    pub last_pending_ids: Option<Vec<uuid::Uuid>>,
}

impl TeamState {
    pub(crate) fn handles(&self) -> Vec<String> {
        self.members.iter().map(|m| m.handle.clone()).collect()
    }

    pub(crate) fn member(&self, session_id: SessionId) -> Option<&TeamMember> {
        self.members.iter().find(|m| m.session_id == session_id)
    }

    pub(crate) fn member_mut(&mut self, session_id: SessionId) -> Option<&mut TeamMember> {
        self.members.iter_mut().find(|m| m.session_id == session_id)
    }

    pub(crate) fn status_summary(&self) -> String {
        self.members
            .iter()
            .map(|m| format!("@{} {}", m.handle, status_word(&m.status)))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn status_word(status: &SessionStatus) -> &'static str {
    match status {
        SessionStatus::Idle => "idle",
        SessionStatus::Starting | SessionStatus::Streaming => "working",
        SessionStatus::NeedsApproval => "awaiting-approval",
        SessionStatus::Error(_) => "error",
        SessionStatus::Closed => "closed",
    }
}

/// The byte-identical shared part of every team member's first prompt: roster, shared workspace
/// and the strict user-vs-broadcast channel separation.
pub(crate) fn team_preamble(
    roster: &[(String, ProviderId, String)],
    scratchpad: Option<&Path>,
    steer: bool,
) -> String {
    let members = roster
        .iter()
        .map(|(handle, provider, model)| {
            let p = match provider {
                ProviderId::Claude => "Claude",
                ProviderId::Antigravity => "Antigravity",
                ProviderId::Codex => "Codex",
                ProviderId::OpenCode => "OpenCode",
                ProviderId::Grok => "Grok",
                ProviderId::Copilot => "Copilot",
                ProviderId::Local => "Local AI",
            };
            format!("- @{handle} ({p}, {model})")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let scratch = scratchpad
        .map(|dir| {
            format!(
                "\n6. Shared team scratchpad for notes and large specs: {}",
                dir.display()
            )
        })
        .unwrap_or_default();
    let broadcast_rule = if scratchpad.is_some() { 7 } else { 6 };
    let steer_rule = if steer {
        " Exception: <broadcast to=\"@handle\" steer=\"true\"> reaches a working teammate at once. Use it only to stop or correct work in progress (changed requirement, wrong approach, file conflict), never for reports, reviews, hand-offs or acknowledgments."
    } else {
        ""
    };
    format!(
        "[Team Session Instructions]\n\
         Team roster:\n\
         {members}\n\
         \n\
         Communication rules:\n\
         1. Normal text is shown ONLY to the user. Teammates never see normal text.\n\
         2. To send a message to all teammates, wrap it in <broadcast>...</broadcast>. To send it only to specific teammates, add their handles: <broadcast to=\"@handle\">...</broadcast> (several: to=\"@a, @b\"). Teammates are separate sessions, reachable only this way: never use your own sub-agent or messaging tools to contact, imitate or replace one.\n\
         3. Only use <broadcast> when teammates need to act on or know something (e.g. a plan hand-off, completed deliverable, API contract, blocking question, or review findings).\n\
         This holds even when the user asked you directly: when you review a teammate's work or find something they must fix, broadcast the findings, because they cannot read your reply.\n\
         4. NEVER use <broadcast> for acknowledgments (\"Got it\", \"Starting\"), status chatter, or messages meant only for the user.\n\
         5. All teammates share the same working directory: coordinate file ownership and git operations (branch, commit, push) so teammates do not overwrite each other's work. Never write teammates' @handles in commits, pull requests or issues: GitHub would notify a stranger with that name.{scratch}\n\
         {broadcast_rule}. Broadcasts are delivered when your turn ends; do not wait for a reply in the same turn.{steer_rule}\n\
         [End Team Session Instructions]"
    )
}

/// The member-specific line after the shared prefix and rich-output note.
pub(crate) fn team_member_identity(handle: &str) -> String {
    format!(
        "You are @{handle}, part of a multi-model team working together in the same workspace directory."
    )
}

/// Wraps one or more coalesced broadcasts into a provider prompt with live team status and a
/// compact syntax reminder (prevents instruction drift after compaction).
pub(crate) fn format_broadcast_prompt(
    batch: &[PendingBroadcast],
    status_summary: &str,
    steered: bool,
    steer_enabled: bool,
) -> (String, String, String) {
    let mut unique_senders: Vec<&str> = Vec::new();
    let mut digests: Vec<&str> = Vec::new();
    for b in batch {
        if !unique_senders.contains(&b.sender_handle.as_str()) {
            unique_senders.push(b.sender_handle.as_str());
        }
        if let Some(digest) = b.digest.as_deref() {
            if !digests.contains(&digest) {
                digests.push(digest);
            }
        }
    }
    let sender_handle = unique_senders.join(", ");
    let display_text = if batch.len() == 1 {
        batch[0].content.clone()
    } else {
        batch
            .iter()
            .map(|b| format!("From @{}:\n{}", b.sender_handle, b.content))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let body = batch
        .iter()
        .map(|b| {
            let from = &b.sender_handle;
            match b.targets.as_slice() {
                [] => format!("Broadcast from @{from} (whole team):\n{}", b.content),
                [_] => format!(
                    "Direct message from @{from} (only you see this):\n{}",
                    b.content
                ),
                many => {
                    let to = many
                        .iter()
                        .map(|h| format!("@{h}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("Direct message from @{from} (to {to}):\n{}", b.content)
                }
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let changed = if digests.is_empty() {
        String::new()
    } else {
        format!("\n\n{}", digests.join("\n"))
    };
    let steer_clause = if steer_enabled {
        "; add steer=\"true\" to a directed one only to stop or correct a teammate's work in progress"
    } else {
        ""
    };
    let header = if steered {
        format!(
            "[Team steer | status: {status_summary} | sent while you are working: adjust the current work, do not restart it | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>{steer_clause}]"
        )
    } else {
        format!(
            "[Team broadcast | status: {status_summary} | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>{steer_clause}]"
        )
    };
    let prompt_text = format!("{header}\n\n{body}{changed}");
    (sender_handle, display_text, prompt_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preamble_and_header_match_main_when_steer_is_off() {
        let roster = vec![(
            "opus-1".to_string(),
            ProviderId::Claude,
            "claude-opus-4-6".to_string(),
        )];
        let expected = "[Team Session Instructions]\n\
             Team roster:\n\
             - @opus-1 (Claude, claude-opus-4-6)\n\
             \n\
             Communication rules:\n\
             1. Normal text is shown ONLY to the user. Teammates never see normal text.\n\
             2. To send a message to all teammates, wrap it in <broadcast>...</broadcast>. To send it only to specific teammates, add their handles: <broadcast to=\"@handle\">...</broadcast> (several: to=\"@a, @b\"). Teammates are separate sessions, reachable only this way: never use your own sub-agent or messaging tools to contact, imitate or replace one.\n\
             3. Only use <broadcast> when teammates need to act on or know something (e.g. a plan hand-off, completed deliverable, API contract, blocking question, or review findings).\n\
             This holds even when the user asked you directly: when you review a teammate's work or find something they must fix, broadcast the findings, because they cannot read your reply.\n\
             4. NEVER use <broadcast> for acknowledgments (\"Got it\", \"Starting\"), status chatter, or messages meant only for the user.\n\
             5. All teammates share the same working directory: coordinate file ownership and git operations (branch, commit, push) so teammates do not overwrite each other's work. Never write teammates' @handles in commits, pull requests or issues: GitHub would notify a stranger with that name.\n\
             6. Broadcasts are delivered when your turn ends; do not wait for a reply in the same turn.\n\
             [End Team Session Instructions]";
        assert_eq!(team_preamble(&roster, None, false), expected);
        let steered = team_preamble(&roster, None, true);
        assert!(steered.contains("Exception: <broadcast to=\"@handle\" steer=\"true\">"));
        assert!(steered.contains("never for reports, reviews, hand-offs or acknowledgments."));

        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "opus-1".into(),
            targets: Vec::new(),
            content: "hello".into(),
            digest: None,
        }];
        let main_prompt = "[Team broadcast | status: @opus-1 working | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>]\n\nBroadcast from @opus-1 (whole team):\nhello";
        let (sender, display, prompt) =
            format_broadcast_prompt(&batch, "@opus-1 working", false, false);
        assert_eq!(sender, "opus-1");
        assert_eq!(display, "hello");
        assert_eq!(prompt, main_prompt);

        let clause = "; add steer=\"true\" to a directed one only to stop or correct a teammate's work in progress";
        let (_, _, enabled) = format_broadcast_prompt(&batch, "@opus-1 working", false, true);
        assert!(enabled.starts_with(&format!(
            "[Team broadcast | status: @opus-1 working | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>{clause}]\n\n"
        )));
        let (_, _, steered_prompt) = format_broadcast_prompt(&batch, "@opus-1 working", true, true);
        assert!(steered_prompt.starts_with(&format!(
            "[Team steer | status: @opus-1 working | sent while you are working: adjust the current work, do not restart it | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>{clause}]\n\n"
        )));
    }
}
