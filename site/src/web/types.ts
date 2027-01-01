// The JSON wire protocol of crates/remote/src/proto.rs.

export type SessionKind = "single" | "multi";
export type RemoteStatus = "closed" | "starting" | "idle" | "streaming" | "needs_approval" | "error";
export type RemoteRole = "user" | "assistant" | "tool_call" | "tool_result" | "system";

/// A CLI that is ready. `efforts`, `next_model` and `next_effort`: older desktops leave them out.
export interface LaunchProvider {
  id: string;
  name: string;
  /// `efforts`: its thinking levels, `default` first; absent when there is no choice.
  models?: { id: string; label: string; efforts?: Effort[] }[];
  /// What its next solo session starts with.
  next_model?: string;
  next_effort?: Effort;
}

export type Effort = "default" | "low" | "medium" | "high" | "xhigh" | "max";

/// What the phone can start a new session with (protocol 3).
export interface Launchers {
  /// `next_team`: the saved team to offer first there. Older desktops leave it out.
  workspaces: { id: string; name: string; next_team?: string }[];
  providers: LaunchProvider[];
  teams: { id: string; name: string; handles: string[]; providers: string[] }[];
  /// The CLI to offer first. Older desktops leave it out.
  next_provider?: string;
}

export interface RemoteMemberSummary {
  session_id: string;
  handle: string;
  provider: string;
  model_id: string;
  status: RemoteStatus;
}

export interface RemoteSessionSummary {
  id: string;
  kind: SessionKind;
  is_open: boolean;
  title: string;
  workspace: string;
  provider: string | null;
  status: RemoteStatus;
  members: RemoteMemberSummary[];
  pending_permissions: number;
  updated_at: number;
}

export interface RemoteMessage {
  id: string;
  seq: number;
  role: RemoteRole;
  text: string;
  /// Assistant text without its checks block, for turns that have a result card.
  body?: string | null;
  /// Opaque ids of the images a user message attaches (protocol 6).
  images?: string[];
  thinking?: string | null;
  tool_name?: string | null;
  tool_use_id?: string | null;
  tool_payload?: string | null;
  is_error?: boolean;
  created_at: number;
  sender_handle?: string | null;
  /// Whether this message begins an autonomous turn (provider-started).
  starts_turn?: boolean;
}

export type RemoteCheckStatus =
  | "passed"
  | "passed_reported"
  | "failed"
  | "not_confirmed"
  | "not_run"
  | "ran"
  /// Protocol 7: a background check that has not ended, or ended with no result.
  | "running"
  | "stopped";

export interface RemoteCardCheck {
  status: RemoteCheckStatus;
  name: string;
  description: string;
  /// When Xade observed the check start, unix milliseconds; absent when never observed.
  started_at?: number | null;
  /// When Xade observed the check end, unix milliseconds; absent when never observed.
  ended_at?: number | null;
}

export type RemoteOwner = "own" | "shared" | "unknown";

export interface RemoteCardFile {
  path: string;
  added: number;
  removed: number;
  owner: RemoteOwner;
}

/// A finished turn's result card (protocol 6).
export interface RemoteCard {
  /// The message that started the turn: a user message, or an assistant/tool message for an
  /// autonomous turn.
  prompt_id: string;
  /// Highest message seq of the turn, for placement when the prompt is not loaded.
  end_seq: number;
  checks: RemoteCardCheck[];
  checks_off: boolean;
  files: RemoteCardFile[];
  files_more: number;
  /// Totals over every changed file, including those beyond the 50 in `files`.
  added: number;
  removed: number;
  /// Card picture id, the After side of a Before/After pair (protocol 6).
  picture?: string | null;
  /// Before side image id when `picture` is a Before/After pair (protocol 6).
  picture_before?: string | null;
}

export interface RemoteTeamMessage {
  id: string;
  seq: number;
  sender_handle: string | null;
  targets: string[];
  text: string;
  created_at: number;
}

export interface RemotePermission {
  request_id: string;
  session_id: string;
  tool_name: string;
  summary: string;
}

export interface RemoteMemberSnapshot {
  session_id: string;
  handle: string;
  status: RemoteStatus;
  messages: RemoteMessage[];
  cards?: RemoteCard[];
  live_text?: string | null;
  live_thinking?: number | null;
  pending_permissions: RemotePermission[];
  /// Older messages are stored than the snapshot holds (protocol 3).
  has_older?: boolean;
  /// Auto mode of the member's session (protocol 8).
  auto_mode?: boolean;
  /// Its CLI and team role. Older desktops leave them out.
  provider?: string;
  role?: string;
}

/// Where to page back from: a member's session id, or none for the single thread or Team feed.
export interface OlderCursor {
  thread?: string;
  before_seq: number;
}

export interface OlderPage {
  thread?: string | null;
  messages?: RemoteMessage[];
  team_messages?: RemoteTeamMessage[];
  cards?: RemoteCard[];
  has_older: boolean;
}

export type RemoteDelta =
  | { type: "status_changed"; member_id?: string; status: RemoteStatus }
  | { type: "text_delta"; member_id?: string; delta: string }
  | { type: "thinking_delta"; member_id?: string; tokens: number }
  | { type: "message_added"; member_id?: string; message: RemoteMessage }
  | { type: "card"; member_id?: string; card: RemoteCard }
  | { type: "stale_before"; at: number; files_before?: number | null }
  | { type: "team_message_added"; message: RemoteTeamMessage }
  | { type: "broadcast_paused"; paused: boolean; hops: number }
  | { type: "permission_requested"; member_id?: string; request: RemotePermission }
  | { type: "permission_resolved"; member_id?: string; request_id: string }
  | { type: "auto_mode_changed"; member_id?: string; auto_mode: boolean }
  | { type: "turn_complete"; member_id?: string }
  | { type: "error"; member_id?: string; message: string };

export type HostMsg =
  | { type: "disconnect"; reason: string }
  | { type: "ping" }
  | { type: "hello"; xade_version: string; protocol_version: number; reconnect_token?: string | null; voice_ready?: boolean }
  | { type: "transcribed"; job_id: string; text: string }
  | { type: "transcribe_failed"; job_id: string; error: string }
  | { type: "image"; image_id: string; full: boolean; width: number; height: number; mime: string; data: string }
  | { type: "image_failed"; image_id: string; full: boolean }
  | { type: "sessions"; items: RemoteSessionSummary[] }
  | {
      type: "session_snapshot";
      id: string;
      kind: SessionKind;
      messages: RemoteMessage[];
      cards?: RemoteCard[];
      stale_before?: number | null;
      files_before?: number | null;
      live_text?: string | null;
      live_thinking?: number | null;
      pending_permissions?: RemotePermission[];
      team_messages?: RemoteTeamMessage[];
      member_snapshots?: RemoteMemberSnapshot[];
      broadcast_paused?: number | null;
      has_older?: boolean;
      team_has_older?: boolean;
      /// Auto mode of a single session (protocol 8); always false for a multi-session.
      auto_mode?: boolean;
      /// A single session's CLI, known before its first message. Older desktops leave it out.
      provider?: string;
    }
  | { type: "session_event"; id: string; kind: SessionKind; event: RemoteDelta }
  | { type: "uploaded"; upload_id: string; mention: string }
  | { type: "upload_failed"; upload_id: string; error: string }
  | ({ type: "launchers" } & Launchers)
  | { type: "created"; request_id: string; id: string; kind: SessionKind }
  | { type: "create_failed"; request_id: string; error: string }
  | { type: "older"; id: string; kind: SessionKind; pages: OlderPage[] };

export type ClientMsg =
  | { type: "subscribe"; id: string; kind: SessionKind }
  | { type: "send"; id: string; kind: SessionKind; text: string; steer: boolean }
  | { type: "interrupt"; id: string; kind: SessionKind }
  | { type: "respond_permission"; session_id: string; request_id: string; allow: boolean; enable_auto: boolean }
  | { type: "set_auto_mode"; session_id: string; on: boolean }
  | { type: "resume_broadcasts"; multi_id: string }
  | { type: "ping" }
  | { type: "pause" }
  | { type: "resume" }
  | { type: "upload"; upload_id: string; name: string; index: number; total: number; data: string }
  | { type: "transcribe"; job_id: string; index: number; total: number; data: string }
  | { type: "cancel_transcribe"; job_id: string }
  | { type: "load_image"; image_id: string; full: boolean }
  | { type: "new_session"; request_id: string; workspace_id: string; provider: string; model?: string; effort?: Effort }
  | { type: "new_multi"; request_id: string; workspace_id: string; team_id: string }
  | { type: "close"; id: string; kind: SessionKind }
  | { type: "load_older"; id: string; kind: SessionKind; cursors: OlderCursor[] }
  | { type: "disconnect" };
