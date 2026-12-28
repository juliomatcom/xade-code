// The Team tab's feed: the user's prompts, model-to-model broadcasts and every member's finished
// replies, in one chronological list. Pure, so the node tests can drive it.

import type { Opened } from "./store.ts";
import type { RemoteCard } from "./types.ts";

export type TeamFeedItem =
  | { kind: "user"; id: string; text: string; targets: string[]; created_at: number; seq: number }
  | { kind: "broadcast"; id: string; text: string; handle: string; targets: string[]; created_at: number; seq: number }
  | {
      kind: "member";
      id: string;
      text: string;
      /// The reply without its checks block, when it differs; shown when the turn has a card.
      body: string | null;
      handle: string;
      sessionId: string;
      created_at: number;
      seq: number;
    }
  | {
      kind: "card";
      id: string;
      card: RemoteCard;
      handle: string;
      sessionId: string;
      created_at: number;
      seq: number;
    };

// Same second: the prompt, then the replies it caused, then their broadcasts, then the turn's card.
export const TEAM_FEED_RANK = { user: 0, member: 1, broadcast: 2, card: 3 } as const;

// Strips <broadcast>...</broadcast> blocks (already shown separately as broadcast items).
const BROADCAST_RE = /<broadcast\b[^>]*>[\s\S]*?<\/broadcast>/gi;

export function buildTeamFeed(opened: Pick<Opened, "teamMessages" | "members">): TeamFeedItem[] {
  const items: TeamFeedItem[] = [];
  for (const m of opened.teamMessages) {
    if (m.sender_handle === null) items.push({ kind: "user", id: m.id, text: m.text, targets: m.targets, created_at: m.created_at, seq: m.seq });
    else items.push({ kind: "broadcast", id: m.id, text: m.text, handle: m.sender_handle, targets: m.targets, created_at: m.created_at, seq: m.seq });
  }
  for (const [sessionId, member] of Object.entries(opened.members)) {
    for (const m of member.thread.messages) {
      if (m.role !== "assistant") continue;
      const strip = (s: string) => s.replace(BROADCAST_RE, "").trim();
      const text = strip(m.text);
      if (!text) continue;
      const body = m.body == null ? null : strip(m.body);
      items.push({
        kind: "member",
        id: `${sessionId}:${m.id}`,
        text,
        body,
        handle: member.handle,
        sessionId,
        created_at: m.created_at,
        seq: m.seq,
      });
    }
  }
  return items.sort((a, b) => a.created_at - b.created_at || TEAM_FEED_RANK[a.kind] - TEAM_FEED_RANK[b.kind] || a.seq - b.seq);
}

/** Members with a turn in flight, with whatever they have streamed so far. */
export function liveMembers(opened: Pick<Opened, "members">) {
  return Object.entries(opened.members)
    .filter(([, m]) => m.thread.status === "starting" || m.thread.status === "streaming" || m.thread.liveText !== "")
    .map(([sessionId, m]) => ({ sessionId, handle: m.handle, text: m.thread.liveText }));
}

/** Handles matching an `@prefix` typed at the start of the message (none once `:` or a space follows). */
export function handleCompletions(text: string, handles: string[]): string[] {
  const t = text.trimStart();
  if (!t.startsWith("@")) return [];
  const q = t.slice(1);
  if (q.includes(":") || /\s/.test(q)) return [];
  const lower = q.toLowerCase();
  return handles.filter((h) => h.toLowerCase().startsWith(lower));
}

/** A leading `@handle:` target after the text is trimmed. */
const TARGET_RE = /^@([^\s:]+):\s*/;

const knownHandle = (raw: string, handles: string[]): string | null =>
  handles.find((h) => h.toLowerCase() === raw.toLowerCase()) ?? null;

/** The known handle of an inline leading `@handle:` target after the text is trimmed, if any. */
export function parseTarget(text: string, handles: string[]): string | null {
  const target = TARGET_RE.exec(text.trimStart());
  return target ? knownHandle(target[1], handles) : null;
}

/** Removes a known leading `@handle:` target, or a typed `@prefix` with no target yet. */
export function stripTarget(text: string, handles: string[]): string {
  const t = text.trimStart();
  const target = TARGET_RE.exec(t);
  if (target && knownHandle(target[1], handles)) return t.slice(target[0].length);
  if (/^@[^\s:]*\s*$/.test(t)) return "";
  return text;
}

/** Inline `@handle:` wins, then the sticky pill if its handle is still a member, else All. */
export function effectiveTarget(text: string, handles: string[], sticky: string | null): string | null {
  return parseTarget(text, handles) ?? (sticky ? knownHandle(sticky, handles) : null);
}

/** The team message to send: an inline target stays, else sticky prepends `@handle:`, then wire form. */
export function composeTeamText(text: string, handles: string[], sticky: string | null, protocol: number): string {
  const t = text.trim();
  const stickyHandle = parseTarget(t, handles) ? null : sticky ? knownHandle(sticky, handles) : null;
  const addressed = stickyHandle ? `@${stickyHandle}: ${t}` : t;
  return wireText(addressed, handles, protocol);
}

/** Whether a team input holds message text beyond an optional `@handle:` target prefix. */
export function hasTeamBody(text: string, handles: string[]): boolean {
  const t = text.trimStart();
  const target = TARGET_RE.exec(t);
  const body =
    target && handles.some((h) => h.toLowerCase() === target[1].toLowerCase())
      ? t.slice(target[0].length)
      : t;
  return body.trim().length > 0;
}

/**
 * Older desktops (protocol < 5) read a targeted team message as `#handle:`; send them that
 * form when the text starts with `@<known handle>:` and leave everything else alone.
 */
export function wireText(text: string, handles: string[], protocol: number): string {
  if (protocol >= 5) return text;
  const target = /^@([^\s:]+):/.exec(text);
  if (!target) return text;
  const known = handles.some((h) => h.toLowerCase() === target[1].toLowerCase());
  return known ? `#${text.slice(1)}` : text;
}
