// Placement of a turn's result card in a transcript and in the Team feed (protocol 6).

import { cardList } from "./store.ts";
import type { Opened } from "./store.ts";
import { TEAM_FEED_RANK } from "./team.ts";
import type { TeamFeedItem } from "./team.ts";
import type { RemoteCard, RemoteCardCheck, RemoteCheckStatus, RemoteMessage } from "./types.ts";

export type ShownCheckStatus = RemoteCheckStatus | "out_of_date";

/// The check status shown on the phone: mirrors `CheckRow::shown_status`. A pass observed at
/// `started_at` goes out of date when it is strictly before `files_before` or its end is before
/// `stale_before`; failed and not-run checks never do.
export function shownCheckStatus(
  check: RemoteCardCheck,
  staleBefore: number | null | undefined,
  filesBefore?: number | null,
): ShownCheckStatus {
  if (staleBefore == null || check.started_at == null) return check.status;
  if (check.status !== "passed" && check.status !== "passed_reported") return check.status;
  const files = filesBefore ?? staleBefore;
  const stale = check.started_at < files || (check.ended_at ?? check.started_at) < staleBefore;
  return stale ? "out_of_date" : check.status;
}

/// Whether `m` starts a turn: a user prompt other than a steer that joined the running turn, or the
/// first message of an autonomous provider-started turn.
export function startsTurn(m: RemoteMessage): boolean {
  return (m.role === "user" && m.tool_name !== "steered") || m.starts_turn === true;
}

function dedupe(cards: RemoteCard[]): RemoteCard[] {
  const byPrompt = new Map<string, RemoteCard>();
  for (const card of cards) byPrompt.set(card.prompt_id, card);
  return [...byPrompt.values()];
}

/// Index range of the messages a card covers. `start`/`end` are `-1` when the card belongs
/// before the first loaded message (no prompt and no message seq reaches its `end_seq`).
export function cardTurnRange(messages: RemoteMessage[], card: RemoteCard): { start: number; end: number } {
  if (messages.length === 0) return { start: -1, end: -1 };
  const prompt = messages.findIndex((m) => m.id === card.prompt_id && startsTurn(m));
  if (prompt >= 0) {
    const next = messages.findIndex((m, i) => i > prompt && startsTurn(m));
    return { start: prompt, end: next >= 0 ? next - 1 : messages.length - 1 };
  }
  let anchor = -1;
  for (let i = messages.length - 1; i >= 0; i--) {
    const seq = messages[i].seq;
    if (seq > 0 && seq <= card.end_seq) {
      anchor = i;
      break;
    }
  }
  if (anchor < 0) return { start: -1, end: -1 };
  const next = messages.findIndex((m, i) => i > anchor && startsTurn(m));
  const end = next >= 0 ? next - 1 : messages.length - 1;
  let start = 0;
  for (let i = anchor; i >= 0; i--) {
    if (startsTurn(messages[i])) {
      start = i;
      break;
    }
  }
  return { start, end };
}

export interface CardPlacement {
  /// Cards drawn after the message at that index; `-1` means before the first message.
  after: Map<number, RemoteCard[]>;
  /// Indices of messages belonging to a turn that has a card, so its replies show `body`.
  withCard: Set<number>;
}

/// Where `cards` are drawn in `messages`: after the turn's last message when its prompt is
/// loaded, else after the last message with `seq <= card.end_seq`.
export function placeCards(messages: RemoteMessage[], cards: RemoteCard[]): CardPlacement {
  const after = new Map<number, RemoteCard[]>();
  const withCard = new Set<number>();
  for (const card of dedupe(cards)) {
    const { start, end } = cardTurnRange(messages, card);
    if (start >= 0 && end >= start) {
      for (let i = start; i <= end; i++) withCard.add(i);
    }
    const list = after.get(end) ?? [];
    list.push(card);
    after.set(end, list);
  }
  return { after, withCard };
}

/// The Team feed with each member's card as its own item at the time of the turn's last
/// message, after that member's reply and broadcasts. A broadcast-only reply still gets one.
export function placeTeamCards(
  opened: Pick<Opened, "members">,
  feed: TeamFeedItem[],
): TeamFeedItem[] {
  const items = [...feed];
  for (const [sessionId, member] of Object.entries(opened.members)) {
    const messages = member.thread.messages;
    for (const card of dedupe(cardList(member.thread.cards))) {
      const { end } = cardTurnRange(messages, card);
      if (end < 0) continue;
      const last = messages[end];
      items.push({
        kind: "card",
        id: `${sessionId}:card:${card.prompt_id}`,
        card,
        handle: member.handle,
        sessionId,
        created_at: last.created_at,
        seq: last.seq,
      });
    }
  }
  return items.sort(
    (a, b) => a.created_at - b.created_at || TEAM_FEED_RANK[a.kind] - TEAM_FEED_RANK[b.kind] || a.seq - b.seq,
  );
}

/// Feed item ids of member messages whose turn has a card, so the feed renders `body`.
export function teamCardMessageIds(opened: Pick<Opened, "members">): Set<string> {
  const ids = new Set<string>();
  for (const [sessionId, member] of Object.entries(opened.members)) {
    const messages = member.thread.messages;
    const { withCard } = placeCards(messages, cardList(member.thread.cards));
    for (const index of withCard) ids.add(`${sessionId}:${messages[index].id}`);
  }
  return ids;
}


export type CheckState = "failed" | "running" | "passed" | "out_of_date" | "not_confirmed" | "stopped" | "not_run";

/// The order of the closed row, as on the computer.
const CHECK_STATES: CheckState[] = ["failed", "running", "passed", "out_of_date", "not_confirmed", "stopped", "not_run"];

/// The checks of a card by shown state, in row order, leaving out empty states. A pass only the
/// model reported and a command that only ran both count as not confirmed.
export function checkGroups(
  checks: RemoteCardCheck[],
  staleBefore: number | null | undefined,
  filesBefore?: number | null,
): { state: CheckState; names: string[] }[] {
  const names = new Map<CheckState, string[]>();
  for (const check of checks) {
    const shown = shownCheckStatus(check, staleBefore, filesBefore);
    const state = shown === "passed_reported" || shown === "ran" ? "not_confirmed" : shown;
    names.set(state, [...(names.get(state) ?? []), check.name]);
  }
  return CHECK_STATES.filter((state) => names.has(state)).map((state) => ({ state, names: names.get(state)! }));
}
