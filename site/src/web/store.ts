// What the page knows about the desktop: the session list and the subscribed session, folded
// from host messages. Pure, so the node tests can drive it.

import type {
  HostMsg,
  Launchers,
  OlderCursor,
  OlderPage,
  RemoteCard,
  RemoteDelta,
  RemoteMessage,
  RemotePermission,
  RemoteSessionSummary,
  RemoteStatus,
  RemoteTeamMessage,
  SessionKind,
} from "./types.ts";

/// A thread's cards by prompt id: a second card for the same prompt replaces the first.
export function cardsById(cards: RemoteCard[] | undefined, into: Record<string, RemoteCard> = {}): Record<string, RemoteCard> {
  const out = { ...into };
  for (const card of cards ?? []) out[card.prompt_id] = card;
  return out;
}

/// A thread's cards as a list, in a stable order.
export function cardList(cards: Record<string, RemoteCard> | undefined): RemoteCard[] {
  return Object.values(cards ?? {});
}

/// A transcript and what is in flight on it: one single session, or one member of a team.
export interface Thread {
  status: RemoteStatus;
  /// Auto mode of the thread's session (protocol 8; always false for a Team feed).
  autoMode: boolean;
  messages: RemoteMessage[];
  liveText: string;
  liveThinking: number | null;
  permissions: RemotePermission[];
  /// Older messages are stored on the desktop than this holds: scrolling up loads them.
  hasOlder: boolean;
  /// Result cards of finished turns, by prompt id.
  cards?: Record<string, RemoteCard>;
}

export interface Opened {
  id: string;
  kind: SessionKind;
  thread: Thread;
  teamMessages: RemoteTeamMessage[];
  /// A single session's CLI; absent on older desktops.
  provider?: string;
  /// Team members by session id, with their handle, CLI and role.
  members: Record<string, { handle: string; provider?: string; role?: string; thread: Thread }>;
  paused: number | null;
  /// The Team feed has older entries stored than `teamMessages` holds.
  teamHasOlder: boolean;
  /// A `load_older` is in flight.
  loadingOlder: boolean;
  /// Texts sent from this page that the desktop has not echoed back yet.
  pending?: string[];
  error: string | null;
  /// Unix milliseconds before which passing checks are out of date.
  staleBefore?: number | null;
  /// Unix milliseconds before which passing checks are out of date for non-lockfile edits.
  filesBefore?: number | null;
}

/// Whether nothing was said in `thread` yet and nothing is going on: the chat greets instead of
/// staying blank. A closed one greets too, such as an unused team opened from Recent.
export const isBlank = (thread: Thread) =>
  (thread.status === "idle" || thread.status === "closed") &&
  thread.messages.length === 0 && !thread.liveText && !thread.liveThinking && !thread.hasOlder && thread.permissions.length === 0;

export interface State {
  hello: boolean;
  /// The desktop's protocol version, from its hello (0 before it).
  protocol: number;
  /// The desktop's Xade Code version, from its hello ("" before it).
  desktopVersion: string;
  /// Whether the desktop can transcribe now; null when it never said (before protocol 4).
  voiceReady: boolean | null;
  sessions: RemoteSessionSummary[];
  opened: Opened | null;
  /// The desktop could not open the session just asked for.
  notice: string | null;
  /// What a new session can start with; null until the desktop sends it (protocol 3).
  launchers: Launchers | null;
}

export const initialState: State = { hello: false, protocol: 0, desktopVersion: "", voiceReady: null, sessions: [], opened: null, notice: null, launchers: null };

const emptyThread = (status: RemoteStatus = "idle"): Thread => ({
  status,
  autoMode: false,
  messages: [],
  liveText: "",
  liveThinking: null,
  permissions: [],
  hasOlder: false,
  cards: {},
});

function applyToThread(t: Thread, e: RemoteDelta): Thread {
  switch (e.type) {
    case "status_changed":
      return { ...t, status: e.status };
    case "text_delta":
      return { ...t, liveText: t.liveText + e.delta };
    case "thinking_delta":
      return { ...t, liveThinking: e.tokens };
    case "message_added": {
      if (t.messages.some((m) => m.id === e.message.id)) return t;
      // A finished assistant block replaces the text that was streaming it.
      const done = e.message.role === "assistant";
      return {
        ...t,
        messages: [...t.messages, e.message],
        liveText: done ? "" : t.liveText,
        liveThinking: done ? null : t.liveThinking,
      };
    }
    case "permission_requested":
      return { ...t, permissions: [...t.permissions.filter((p) => p.request_id !== e.request.request_id), e.request] };
    case "permission_resolved":
      return { ...t, permissions: t.permissions.filter((p) => p.request_id !== e.request_id) };
    case "auto_mode_changed":
      return { ...t, autoMode: e.auto_mode };
    case "card":
      return { ...t, cards: { ...(t.cards ?? {}), [e.card.prompt_id]: e.card } };
    case "turn_complete":
      return { ...t, liveText: "", liveThinking: null };
    default:
      return t;
  }
}

/// Whether to subscribe to the open chat again. The desktop lists a chat only once it has a message,
/// so one never listed is a new chat still there, not a gone one.
export function stillThere(items: { id: string; kind: SessionKind }[], target: { id: string; kind: SessionKind }, listed: Set<string>): boolean {
  return items.some((s) => s.id === target.id && s.kind === target.kind) || !listed.has(target.id);
}

/// Shows `text` at once: the desktop echoes it only after the CLI is up, which takes seconds.
export function addPending(o: Opened, text: string): Opened {
  return { ...o, error: null, pending: [...(o.pending ?? []), text] };
}

/// The oldest sent text gives way to the echo that just arrived, matched by order: the desktop
/// assigns its own ids and may rewrite the text. A refusal drops them all.
function settlePending(o: Opened, e: RemoteDelta): string[] | undefined {
  if (!o.pending?.length) return o.pending;
  if (e.type === "error") return [];
  const echoed =
    o.kind === "single"
      ? e.type === "message_added" && e.message.role === "user" && !o.thread.messages.some((m) => m.id === e.message.id)
      : e.type === "team_message_added" && !e.message.sender_handle && !o.teamMessages.some((m) => m.id === e.message.id);
  return echoed ? o.pending.slice(1) : o.pending;
}

export function applyEvent(o: Opened, e: RemoteDelta): Opened {
  const pending = settlePending(o, e);
  const next = applyDelta(o, e);
  return pending === o.pending ? next : { ...next, pending };
}

function applyDelta(o: Opened, e: RemoteDelta): Opened {
  switch (e.type) {
    case "team_message_added":
      return o.teamMessages.some((m) => m.id === e.message.id)
        ? o
        : { ...o, teamMessages: [...o.teamMessages, e.message] };
    case "broadcast_paused":
      return { ...o, paused: e.paused ? e.hops : null };
    case "stale_before":
      return { ...o, staleBefore: e.at, filesBefore: e.files_before ?? null };
    case "error":
      return e.member_id ? o : { ...o, error: e.message };
    default: {
      const memberId = "member_id" in e ? e.member_id : undefined;
      if (memberId) {
        const m = o.members[memberId];
        if (!m) return o;
        return { ...o, members: { ...o.members, [memberId]: { ...m, thread: applyToThread(m.thread, e) } } };
      }
      return { ...o, thread: applyToThread(o.thread, e) };
    }
  }
}

export function reduce(state: State, msg: HostMsg): State {
  switch (msg.type) {
    case "disconnect":
    case "ping":
    case "uploaded":
    case "upload_failed":
    case "created":
    case "create_failed":
    case "transcribed":
    case "transcribe_failed":
      return state;
    case "older":
      if (!state.opened || state.opened.id !== msg.id) return state;
      return { ...state, opened: applyOlder(state.opened, msg.pages) };
    case "launchers": {
      const { type: _, ...launchers } = msg;
      return { ...state, launchers };
    }
    case "hello":
      return { ...state, hello: true, protocol: msg.protocol_version, desktopVersion: msg.xade_version, voiceReady: msg.voice_ready ?? null };
    case "sessions": {
      // The sidebar's status also drives the open session's header and composer.
      const items = msg.items;
      return { ...state, sessions: items };
    }
    case "session_snapshot": {
      const members: Opened["members"] = {};
      for (const m of msg.member_snapshots ?? []) {
        members[m.session_id] = {
          handle: m.handle,
          provider: m.provider,
          role: m.role,
          thread: {
            status: m.status,
            autoMode: m.auto_mode ?? false,
            messages: m.messages,
            liveText: m.live_text ?? "",
            liveThinking: m.live_thinking ?? null,
            permissions: m.pending_permissions,
            hasOlder: m.has_older ?? false,
            cards: cardsById(m.cards),
          },
        };
      }
      const summary = state.sessions.find((s) => s.id === msg.id);
      return {
        ...state,
        notice: null,
        opened: {
          id: msg.id,
          kind: msg.kind,
          provider: msg.provider,
          thread: {
            ...emptyThread(summary?.status ?? "idle"),
            autoMode: msg.auto_mode ?? false,
            messages: msg.messages,
            liveText: msg.live_text ?? "",
            liveThinking: msg.live_thinking ?? null,
            permissions: msg.pending_permissions ?? [],
            hasOlder: msg.has_older ?? false,
            cards: cardsById(msg.cards),
          },
          teamMessages: msg.team_messages ?? [],
          members,
          paused: msg.broadcast_paused ?? null,
          teamHasOlder: msg.team_has_older ?? false,
          loadingOlder: false,
          error: null,
          staleBefore: msg.stale_before ?? null,
          filesBefore: msg.files_before ?? null,
        },
      };
    }
    case "session_event":
      if (!state.opened || state.opened.id !== msg.id) {
        // An error for a session that never opened is the answer to a failed subscribe.
        return msg.event.type === "error" && !msg.event.member_id ? { ...state, notice: msg.event.message } : state;
      }
      return { ...state, opened: applyEvent(state.opened, msg.event) };
    default:
      // A message this page does not know (a newer desktop) changes nothing.
      return state;
  }
}

/// Older items go before what is held; anything already held (by id) is kept once. Also says
/// whether anything was added: a page that adds nothing ends paging for that thread.
function prepend<T extends { id: string }>(older: T[] | undefined, held: T[]): [T[], boolean] {
  if (!older?.length) return [held, false];
  const ids = new Set(held.map((m) => m.id));
  const fresh = older.filter((m) => !ids.has(m.id));
  return [[...fresh, ...held], fresh.length > 0];
}

/// Adds the pages a `load_older` brought back to the threads they belong to.
/// No pages means the desktop could not read the session: paging stops (reopening retries), so a
/// screen that cannot scroll never asks again and again.
export function applyOlder(o: Opened, pages: OlderPage[]): Opened {
  if (pages.length === 0) {
    const members = Object.fromEntries(Object.entries(o.members).map(([id, m]) => [id, { ...m, thread: { ...m.thread, hasOlder: false } }]));
    return { ...o, loadingOlder: false, teamHasOlder: false, thread: { ...o.thread, hasOlder: false }, members };
  }
  let next: Opened = { ...o, loadingOlder: false };
  for (const p of pages) {
    const thread = p.thread ?? null;
    if (thread === null && o.kind === "multi") {
      const [teamMessages, added] = prepend(p.team_messages, next.teamMessages);
      next = { ...next, teamMessages, teamHasOlder: added && p.has_older };
    } else if (thread === null) {
      const [messages, added] = prepend(p.messages, next.thread.messages);
      const cards = cardsById(p.cards, next.thread.cards);
      next = { ...next, thread: { ...next.thread, messages, cards, hasOlder: added && p.has_older } };
    } else if (next.members[thread]) {
      const m = next.members[thread];
      const [messages, added] = prepend(p.messages, m.thread.messages);
      const cards = cardsById(p.cards, m.thread.cards);
      next = { ...next, members: { ...next.members, [thread]: { ...m, thread: { ...m.thread, messages, cards, hasOlder: added && p.has_older } } } };
    }
  }
  return next;
}

/// The oldest stored seq held: live echoes carry 0 and are never a cursor.
function oldestSeq(items: { seq: number }[]): number | null {
  let min: number | null = null;
  for (const m of items) if (m.seq > 0 && (min === null || m.seq < min)) min = m.seq;
  return min;
}

/// What scrolling to the top of a tab pages back: the thread shown, or on the Team tab the feed
/// and every member (its replies are part of the feed).
export function olderCursors(o: Opened, tab: string | null): OlderCursor[] {
  const out: OlderCursor[] = [];
  const add = (hasOlder: boolean, items: { seq: number }[], thread?: string) => {
    const before = oldestSeq(items);
    if (hasOlder && before !== null) out.push(thread ? { thread, before_seq: before } : { before_seq: before });
  };
  if (o.kind === "single") add(o.thread.hasOlder, o.thread.messages);
  else if (tab && tab !== "team" && o.members[tab]) add(o.members[tab].thread.hasOlder, o.members[tab].thread.messages, tab);
  else {
    add(o.teamHasOlder, o.teamMessages);
    for (const [id, m] of Object.entries(o.members)) add(m.thread.hasOlder, m.thread.messages, id);
  }
  return out;
}
