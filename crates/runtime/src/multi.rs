//! Multi-session team state, preambles, and broadcast queueing/routing helpers.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use time::OffsetDateTime;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{watch, OnceCell};
use xade_core::{
    format_team_roles_with_worktrees, lead_rule, worktree_rule, Delivery, MemberRole, MultiSession,
    MultiSessionId, ProviderId, SessionId, SessionStatus, TeamStyle, UsageTotals, LEAD_ROLE,
};

use crate::turn_files::Snapshot;
use crate::worktree::LandedFile;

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
    /// The Lead was answered for its land note; `waking` is true for Landed/Conflict, and false
    /// sets the `lead_noticed` guard.
    LandAnswered {
        multi_id: MultiSessionId,
        generation: u64,
        waking: bool,
    },
    /// A landing ended, on whatever path: the Builder takes the commands it was sent meanwhile.
    LandingReleased { session_id: SessionId },
}

/// Builders whose worktree is being landed right now.
pub(crate) type Landings = Arc<Mutex<HashSet<SessionId>>>;

pub(crate) fn is_landing(landings: &Landings, session_id: SessionId) -> bool {
    landings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&session_id)
}

/// Keeps a Builder from starting a turn while its worktree is landed. Released on drop, so a
/// note that is interrupted, lost or closed never leaves the Builder held.
#[derive(Debug)]
pub(crate) struct LandingHold {
    session_id: SessionId,
    landings: Landings,
    tx: UnboundedSender<MemberSignal>,
}

impl LandingHold {
    pub(crate) fn new(
        landings: &Landings,
        session_id: SessionId,
        tx: UnboundedSender<MemberSignal>,
    ) -> Arc<Self> {
        landings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session_id);
        Arc::new(Self {
            session_id,
            landings: landings.clone(),
            tx,
        })
    }
}

impl Drop for LandingHold {
    fn drop(&mut self) {
        self.landings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.session_id);
        let _ = self.tx.send(MemberSignal::LandingReleased {
            session_id: self.session_id,
        });
    }
}

/// One Builder named by the Lead's `<land>` tag.
#[derive(Debug, Clone)]
pub(crate) enum LandRequest {
    Land {
        session_id: SessionId,
        handle: String,
        /// The worktree root holding the Builder's workspace folder.
        root: PathBuf,
        /// Set when the note is dispatched, never while it waits in the Lead's queue.
        hold: Option<Arc<LandingHold>>,
    },
    /// The Builder is still working, has a queued message, or is being landed.
    Busy { handle: String },
    /// The name matched no Builder with a worktree.
    NoWorktree { name: String },
}

pub(crate) fn land_landed_text(handle: &str, files: &[LandedFile]) -> String {
    let listed = files
        .iter()
        .map(|f| format!("{} {}", f.status, f.path))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Landed @{handle}'s work in the main folder: {listed}. Run the checks here before you report to the user."
    )
}

pub(crate) fn land_conflict_text(handle: &str, files: &[String]) -> String {
    let location = if files.is_empty() {
        "the main folder".to_string()
    } else {
        format!("the main folder in {}", files.join(", "))
    };
    format!(
        "@{handle}'s work conflicts with {location}. Nothing was landed. Its worktree now has the latest files with conflict markers: ask @{handle} to fix them, then land again."
    )
}

pub(crate) fn land_nothing_text(handle: &str) -> String {
    format!("@{handle} has nothing to land.")
}

pub(crate) fn land_busy_text(handle: &str) -> String {
    format!("@{handle} is still working. Land it after it reports.")
}

pub(crate) fn land_no_worktree_text(name: &str) -> String {
    format!(
        "@{} is not a Builder with a worktree, so nothing was landed.",
        name.trim_start_matches('@')
    )
}

pub(crate) fn land_error_text(handle: &str, error: &str) -> String {
    format!("@{handle}'s work could not be landed: {error}")
}

#[derive(Debug, Clone)]
pub(crate) struct PendingBroadcast {
    /// The Team feed message this broadcast was emitted as.
    pub team_message_id: uuid::Uuid,
    pub sender_handle: String,
    /// Canonical handles it was addressed to; empty for the whole team.
    pub targets: Vec<String>,
    /// Teammates named when the message was rerouted to the Lead; empty otherwise.
    pub requested: Vec<String>,
    pub content: String,
    /// Workspace change digest from the sender's turn, shown only in the recipient prompt.
    pub digest: Option<String>,
    /// A system note from Xade Code rather than a teammate's message.
    pub notice: bool,
    /// Builder landings processed when the Lead starts this note's turn.
    pub land: Vec<LandRequest>,
    /// Whether a non-waking land result may wake the Lead (the `lead_noticed` guard).
    pub land_allowed: bool,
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
    /// A Lead sent this member a turn and it has not broadcast a report back yet.
    pub awaiting_lead_report: bool,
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
    /// Raw `<land>` names the Lead wrote this turn; flushed into one note at turn end.
    pub pending_lands: Vec<String>,
}

impl TeamMember {
    /// Working, or about to: its worktree must not be landed or removed.
    pub(crate) fn busy(&self) -> bool {
        self.status != SessionStatus::Idle
            || !self.queued_user.is_empty()
            || !self.queued_broadcasts.is_empty()
            || self.refresh.is_some()
            || self.background > 0
    }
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
    /// A Lead notice was queued since the last user message or valid Lead broadcast.
    pub lead_noticed: bool,
    /// Last set of waiting Team feed message ids sent to the UI; `None` before the first sync.
    pub last_pending_ids: Option<Vec<uuid::Uuid>>,
    /// Inline team instructions supplied when starting a one-off session.
    pub inline_instructions: Option<String>,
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
    roles: &[MemberRole],
    style: Option<TeamStyle>,
    worktrees: &[(String, String)],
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
    let lead = roles
        .iter()
        .find(|r| r.role.eq_ignore_ascii_case(LEAD_ROLE))
        .map(|r| r.handle.as_str());
    let steer_rule = if steer {
        " Exception: <broadcast to=\"@handle\" steer=\"true\"> reaches a working teammate at once. Use it only to stop or correct work in progress (changed requirement, wrong approach, file conflict), never for reports, reviews, hand-offs or acknowledgments."
    } else if lead.is_some() {
        " Exception: only the Lead may add steer=\"true\" (<broadcast to=\"@handle\" steer=\"true\">) to reach a working teammate at once. Use it only to stop or correct work in progress, or to announce something that changes it (changed requirement, wrong approach, file conflict), never for reports, reviews, hand-offs or acknowledgments. It arrives before your messages still waiting, so say if it replaces one."
    } else {
        ""
    };
    let open = style == Some(TeamStyle::OpenDiscussion);
    let rule_two = match lead {
        Some(lead) => format!("2. {}", lead_rule(lead, open)),
        None => "2. To send a message to all teammates, wrap it in <broadcast>...</broadcast>. To send it only to specific teammates, add their handles: <broadcast to=\"@handle\">...</broadcast> (several: to=\"@a, @b\"). Teammates are separate sessions, reachable only this way: never use your own sub-agent or messaging tools to contact, imitate or replace one.".to_string(),
    };
    let roles_block = format_team_roles_with_worktrees(roles, style, !worktrees.is_empty())
        .map(|block| format!("\n\n{block}"))
        .unwrap_or_default();
    let rule_five = match worktree_rule(worktrees, lead) {
        Some(rule) => rule,
        None => "All teammates share the same working directory: coordinate file ownership and git operations (branch, commit, push) so teammates do not overwrite each other's work. Never write teammates' @handles in commits, pull requests or issues: GitHub would notify a stranger with that name.".to_string(),
    };
    format!(
        "[Team Session Instructions]\n\
         Team roster:\n\
         {members}\n\
         \n\
         Communication rules:\n\
         1. Normal text is shown ONLY to the user. Teammates never see normal text.\n\
         {rule_two}\n\
         3. Only use <broadcast> when teammates need to act on or know something (e.g. a plan hand-off, completed deliverable, API contract, blocking question, or review findings).\n\
         This holds even when the user asked you directly: when you review a teammate's work or find something they must fix, broadcast the findings, because they cannot read your reply.\n\
         4. NEVER use <broadcast> for acknowledgments (\"Got it\", \"Starting\"), status chatter, or messages meant only for the user.\n\
         5. {rule_five}{scratch}\n\
         {broadcast_rule}. Broadcasts are delivered when your turn ends; do not wait for a reply in the same turn.{steer_rule}\n\
         [End Team Session Instructions]{roles_block}"
    )
}

/// The member-specific line after the shared prefix and rich-output note.
pub(crate) fn team_member_identity(handle: &str) -> String {
    format!(
        "You are @{handle}, part of a multi-model team working together in the same workspace directory."
    )
}

/// Whether any real (non-notice) message in `batch` came from `lead` to a non-Lead member.
pub(crate) fn batch_from_lead(
    batch: &[PendingBroadcast],
    lead: Option<&str>,
    member_handle: &str,
) -> bool {
    let Some(lead) = lead else {
        return false;
    };
    !member_handle.eq_ignore_ascii_case(lead)
        && batch
            .iter()
            .any(|b| !b.notice && b.sender_handle.eq_ignore_ascii_case(lead))
}

/// Wraps one or more coalesced broadcasts into a provider prompt with live team status and a
/// compact syntax reminder (prevents instruction drift after compaction).
pub(crate) fn format_broadcast_prompt(
    batch: &[PendingBroadcast],
    status_summary: &str,
    steered: bool,
    steer_enabled: bool,
    lead: Option<&str>,
    recipient_is_lead: bool,
    open: bool,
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
            if b.notice {
                return format!("Note from Xade Code:\n{}", b.content);
            }
            if !b.requested.is_empty() {
                let named = b
                    .requested
                    .iter()
                    .map(|h| format!("@{h}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return format!(
                    "Message from @{from} (written for {named}, sent to you as Lead; forward it if needed):\n{}",
                    b.content
                );
            }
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
    let steer_clause = if steer_enabled || recipient_is_lead {
        "; add steer=\"true\" to a directed one only to stop or correct a teammate's work in progress"
    } else {
        ""
    };
    let from_lead = lead.filter(|l| {
        !recipient_is_lead
            && batch
                .iter()
                .any(|b| !b.notice && b.sender_handle.eq_ignore_ascii_case(l))
    });
    let report_cue = from_lead
        .map(|lead| format!("when done, report results or blockers to @{lead} in a <broadcast> | "))
        .unwrap_or_default();
    let reminder = match lead {
        None => "wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>".to_string(),
        Some(_) if recipient_is_lead => {
            "message teammates by name with <broadcast to=\"@handle\">...</broadcast>".to_string()
        }
        Some(lead) => {
            if open {
                format!(
                    "message the Lead with <broadcast to=\"@{lead}\">...</broadcast>, or another teammate by name with <broadcast to=\"@handle\">...</broadcast>"
                )
            } else {
                format!("message the Lead with <broadcast to=\"@{lead}\">...</broadcast>")
            }
        }
    };
    let header = if steered {
        format!(
            "[Team steer | status: {status_summary} | sent while you are working: adjust the current work, do not restart it | {report_cue}normal text is for the user only; {reminder}{steer_clause}]"
        )
    } else {
        format!(
            "[Team broadcast | status: {status_summary} | {report_cue}normal text is for the user only; {reminder}{steer_clause}]"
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
        assert_eq!(
            team_preamble(&roster, None, false, &[], None, &[]),
            expected
        );
        let steered = team_preamble(&roster, None, true, &[], None, &[]);
        assert!(steered.contains("Exception: <broadcast to=\"@handle\" steer=\"true\">"));
        assert!(steered.contains("never for reports, reviews, hand-offs or acknowledgments."));

        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "opus-1".into(),
            targets: Vec::new(),
            requested: Vec::new(),
            content: "hello".into(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        let main_prompt = "[Team broadcast | status: @opus-1 working | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>]\n\nBroadcast from @opus-1 (whole team):\nhello";
        let (sender, display, prompt) =
            format_broadcast_prompt(&batch, "@opus-1 working", false, false, None, false, false);
        assert_eq!(sender, "opus-1");
        assert_eq!(display, "hello");
        assert_eq!(prompt, main_prompt);

        let clause = "; add steer=\"true\" to a directed one only to stop or correct a teammate's work in progress";
        let (_, _, enabled) =
            format_broadcast_prompt(&batch, "@opus-1 working", false, true, None, false, false);
        assert!(enabled.starts_with(&format!(
            "[Team broadcast | status: @opus-1 working | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>{clause}]\n\n"
        )));
        let (_, _, steered_prompt) =
            format_broadcast_prompt(&batch, "@opus-1 working", true, true, None, false, false);
        assert!(steered_prompt.starts_with(&format!(
            "[Team steer | status: @opus-1 working | sent while you are working: adjust the current work, do not restart it | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>{clause}]\n\n"
        )));
    }

    #[test]
    fn roles_and_lead_change_only_their_own_parts_of_prompts() {
        let roster = vec![
            (
                "opus-1".to_string(),
                ProviderId::Claude,
                "claude-opus-4-6".to_string(),
            ),
            (
                "sonnet-1".to_string(),
                ProviderId::Claude,
                "claude-sonnet-4-6".to_string(),
            ),
        ];
        let roles = vec![
            MemberRole {
                handle: "opus-1".into(),
                role: "Lead".into(),
            },
            MemberRole {
                handle: "sonnet-1".into(),
                role: "Builder".into(),
            },
        ];
        let with_lead = team_preamble(&roster, None, false, &roles, None, &[]);
        let lead_rule = xade_core::lead_rule("opus-1", false);
        assert!(with_lead.contains(&format!("2. {lead_rule}\n3. Only use")));
        assert!(with_lead.ends_with(&format!(
            "[End Team Session Instructions]\n\n{}",
            xade_core::format_team_roles(&roles, None).unwrap()
        )));
        let no_roles = team_preamble(&roster, None, false, &[], None, &[]);
        assert!(!no_roles.contains("[Team Roles]"));
        assert!(no_roles.contains("2. To send a message to all teammates"));
        let builder_only = vec![MemberRole {
            handle: "sonnet-1".into(),
            role: "Builder".into(),
        }];
        let roles_no_lead = team_preamble(&roster, None, false, &builder_only, None, &[]);
        assert!(roles_no_lead.starts_with(&no_roles[..no_roles.len()]));
        assert!(roles_no_lead.contains("2. To send a message to all teammates"));
        assert!(roles_no_lead.contains("[Team Roles]\n- @sonnet-1: Builder."));

        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "sonnet-1".into(),
            targets: vec!["opus-1".into()],
            requested: Vec::new(),
            content: "done".into(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        let (_, _, member_prompt) = format_broadcast_prompt(
            &batch,
            "@opus-1 working",
            false,
            true,
            Some("opus-1"),
            false,
            false,
        );
        assert!(member_prompt.contains(
            "normal text is for the user only; message the Lead with <broadcast to=\"@opus-1\">...</broadcast>; add steer=\"true\""
        ));
        let (_, _, lead_prompt) = format_broadcast_prompt(
            &batch,
            "@opus-1 working",
            false,
            true,
            Some("opus-1"),
            true,
            false,
        );
        assert!(lead_prompt.contains(
            "normal text is for the user only; message teammates by name with <broadcast to=\"@handle\">...</broadcast>; add steer=\"true\""
        ));
        let (_, _, steered_member) = format_broadcast_prompt(
            &batch,
            "@opus-1 working",
            true,
            false,
            Some("opus-1"),
            false,
            false,
        );
        assert!(steered_member.starts_with(
            "[Team steer | status: @opus-1 working | sent while you are working: adjust the current work, do not restart it | normal text is for the user only; message the Lead with <broadcast to=\"@opus-1\">...</broadcast>]\n\n"
        ));

        let rerouted = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "sonnet-1".into(),
            targets: vec!["opus-1".into()],
            requested: vec!["haiku-1".into()],
            content: "for haiku".into(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        let (_, display, rerouted_prompt) = format_broadcast_prompt(
            &rerouted,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            true,
            false,
        );
        assert_eq!(display, "for haiku");
        assert!(rerouted_prompt.ends_with(
            "\n\nMessage from @sonnet-1 (written for @haiku-1, sent to you as Lead; forward it if needed):\nfor haiku"
        ));
        let notice = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "opus-1".into(),
            targets: vec!["opus-1".into()],
            requested: Vec::new(),
            content: "Your message was not delivered: it named no teammate.".into(),
            digest: None,
            notice: true,
            land: Vec::new(),
            land_allowed: true,
        }];
        let (_, display, notice_prompt) = format_broadcast_prompt(
            &notice,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            true,
            false,
        );
        assert_eq!(
            display,
            "Your message was not delivered: it named no teammate."
        );
        assert!(notice_prompt.ends_with(
            "\n\nNote from Xade Code:\nYour message was not delivered: it named no teammate."
        ));
        assert!(!notice_prompt.contains("Direct message from"));
    }

    #[test]
    fn lead_steer_exception_and_header_follow_lead_even_when_setting_is_off() {
        let roster = vec![
            (
                "opus-1".to_string(),
                ProviderId::Claude,
                "claude-opus-4-6".to_string(),
            ),
            (
                "sonnet-1".to_string(),
                ProviderId::Claude,
                "claude-sonnet-4-6".to_string(),
            ),
        ];
        let roles = vec![
            MemberRole {
                handle: "opus-1".into(),
                role: "Lead".into(),
            },
            MemberRole {
                handle: "sonnet-1".into(),
                role: "Builder".into(),
            },
        ];
        let lead_off = team_preamble(&roster, None, false, &roles, None, &[]);
        assert!(lead_off.contains("Exception: only the Lead may add steer=\"true\""));
        assert!(lead_off
            .contains("It arrives before your messages still waiting, so say if it replaces one."));
        let lead_on = team_preamble(&roster, None, true, &roles, None, &[]);
        assert!(lead_on.contains(
            "Exception: <broadcast to=\"@handle\" steer=\"true\"> reaches a working teammate at once."
        ));
        assert!(!lead_on.contains("only the Lead may"));

        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "sonnet-1".into(),
            targets: vec!["opus-1".into()],
            requested: Vec::new(),
            content: "to lead".into(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        let clause = "; add steer=\"true\" to a directed one only to stop or correct a teammate's work in progress";
        let (_, _, to_lead) = format_broadcast_prompt(
            &batch,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            true,
            false,
        );
        assert!(to_lead.contains(clause), "{to_lead}");
        let (_, _, to_member) = format_broadcast_prompt(
            &batch,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            false,
            false,
        );
        assert!(!to_member.contains("add steer=\"true\""), "{to_member}");
    }

    #[test]
    fn lead_sender_cue_only_for_non_lead_recipient_real_lead_messages() {
        let batch = |sender: &str, notice: bool| {
            vec![PendingBroadcast {
                team_message_id: uuid::Uuid::new_v4(),
                sender_handle: sender.into(),
                targets: vec!["sonnet-1".into()],
                requested: Vec::new(),
                content: "do it".into(),
                digest: None,
                notice,
                land: Vec::new(),
                land_allowed: true,
            }]
        };
        let cue = "when done, report results or blockers to @opus-1 in a <broadcast> | normal text is for the user only; message the Lead with <broadcast to=\"@opus-1\">...</broadcast>]";
        let lead_batch = batch("opus-1", false);
        let (_, _, normal) = format_broadcast_prompt(
            &lead_batch,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            false,
            false,
        );
        assert!(
            normal.starts_with(&format!(
                "[Team broadcast | status: @opus-1 working | {cue}\n\n"
            )),
            "{normal}"
        );
        let (_, _, steered) = format_broadcast_prompt(
            &lead_batch,
            "@opus-1 working",
            true,
            false,
            Some("opus-1"),
            false,
            false,
        );
        assert!(
            steered.starts_with(&format!(
                "[Team steer | status: @opus-1 working | sent while you are working: adjust the current work, do not restart it | {cue}\n\n"
            )),
            "{steered}"
        );

        let notice = batch("opus-1", true);
        let (_, _, notice_prompt) = format_broadcast_prompt(
            &notice,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            false,
            false,
        );
        assert!(!notice_prompt.contains("when done, report results or blockers"));

        let peer = batch("haiku-1", false);
        let (_, _, peer_prompt) = format_broadcast_prompt(
            &peer,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            false,
            false,
        );
        assert!(!peer_prompt.contains("when done, report results or blockers"));

        let (_, _, to_lead) = format_broadcast_prompt(
            &lead_batch,
            "@opus-1 working",
            false,
            false,
            Some("opus-1"),
            true,
            false,
        );
        assert!(!to_lead.contains("when done, report results or blockers"));
    }

    #[test]
    fn pinned_team_prompt_text_before_roles() {
        let roster = vec![(
            "opus-1".to_string(),
            ProviderId::Claude,
            "claude-opus-4-6".to_string(),
        )];
        let preamble_without_steer = "[Team Session Instructions]\n\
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
        assert_eq!(
            team_preamble(&roster, None, false, &[], None, &[]),
            preamble_without_steer
        );
        let preamble_with_steer = "[Team Session Instructions]\n\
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
6. Broadcasts are delivered when your turn ends; do not wait for a reply in the same turn. Exception: <broadcast to=\"@handle\" steer=\"true\"> reaches a working teammate at once. Use it only to stop or correct work in progress (changed requirement, wrong approach, file conflict), never for reports, reviews, hand-offs or acknowledgments.\n\
[End Team Session Instructions]";
        assert_eq!(
            team_preamble(&roster, None, true, &[], None, &[]),
            preamble_with_steer
        );

        let batch = vec![PendingBroadcast {
            team_message_id: uuid::Uuid::new_v4(),
            sender_handle: "opus-1".into(),
            targets: Vec::new(),
            requested: Vec::new(),
            content: "hello".into(),
            digest: None,
            notice: false,
            land: Vec::new(),
            land_allowed: true,
        }];
        let body = "\n\nBroadcast from @opus-1 (whole team):\nhello";
        let broadcast_header = "[Team broadcast | status: @opus-1 working | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>";
        let steer_header = "[Team steer | status: @opus-1 working | sent while you are working: adjust the current work, do not restart it | normal text is for the user only; wrap messages for all teammates in <broadcast>...</broadcast>, or for specific ones in <broadcast to=\"@handle\">...</broadcast>";
        let clause = "; add steer=\"true\" to a directed one only to stop or correct a teammate's work in progress";
        let cases = [
            (false, false, format!("{broadcast_header}]{body}")),
            (false, true, format!("{broadcast_header}{clause}]{body}")),
            (true, false, format!("{steer_header}]{body}")),
            (true, true, format!("{steer_header}{clause}]{body}")),
        ];
        for (steered, steer_enabled, expected) in cases {
            let (sender, display, prompt) = format_broadcast_prompt(
                &batch,
                "@opus-1 working",
                steered,
                steer_enabled,
                None,
                false,
                false,
            );
            assert_eq!(sender, "opus-1");
            assert_eq!(display, "hello");
            assert_eq!(
                prompt, expected,
                "steered={steered} enabled={steer_enabled}"
            );
        }
    }
}
