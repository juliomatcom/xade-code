import assert from "node:assert/strict";
import test from "node:test";
import { cardTurnRange, checkGroups, placeCards, placeTeamCards, shownCheckStatus, startsTurn, teamCardMessageIds } from "./cards.ts";
import { applyOlder, initialState, reduce } from "./store.ts";
import { buildTeamFeed } from "./team.ts";

const msg = (id, role, seq, extra = {}) => ({
  id,
  seq,
  role,
  text: id,
  created_at: seq,
  ...extra,
});
const card = (prompt_id, end_seq, extra = {}) => ({
  prompt_id,
  end_seq,
  checks: [],
  checks_off: false,
  files: [{ path: "src/a.ts", added: 2, removed: 1, owner: "own" }],
  files_more: 0,
  added: 2,
  removed: 1,
  ...extra,
});

test("a card draws after the last message of the turn its prompt starts", () => {
  const messages = [
    msg("u1", "user", 1),
    msg("a1", "assistant", 2),
    msg("u2", "user", 3),
    msg("a2", "assistant", 4),
  ];
  const placed = placeCards(messages, [card("u1", 2), card("u2", 4)]);
  assert.deepEqual(placed.after.get(1).map((c) => c.prompt_id), ["u1"]);
  assert.deepEqual(placed.after.get(3).map((c) => c.prompt_id), ["u2"]);
  assert.deepEqual([...placed.withCard], [0, 1, 2, 3]);
});

test("a card with an unloaded prompt falls back to its end_seq", () => {
  const messages = [msg("a1", "assistant", 10), msg("u3", "user", 12), msg("a3", "assistant", 13)];
  const placed = placeCards(messages, [card("u2", 10)]);
  assert.deepEqual(placed.after.get(0).map((c) => c.prompt_id), ["u2"]);
  assert.deepEqual([...placed.withCard], [0]);
});

test("a steered prompt does not start a turn", () => {
  assert.equal(startsTurn(msg("u", "user", 1)), true);
  assert.equal(startsTurn(msg("s", "user", 2, { tool_name: "steered" })), false);
  const messages = [
    msg("u1", "user", 1),
    msg("a1", "assistant", 2),
    msg("s1", "user", 3, { tool_name: "steered" }),
    msg("a2", "assistant", 4),
    msg("u2", "user", 5),
    msg("a3", "assistant", 6),
  ];
  const placed = placeCards(messages, [card("u1", 4)]);
  assert.deepEqual(placed.after.get(3).map((c) => c.prompt_id), ["u1"]);
  assert.ok(placed.after.get(1) === undefined);
  assert.ok(placed.withCard.has(2), "the steered message belongs to the running turn");
  assert.ok(!placed.withCard.has(4));
});

test("an autonomous turn boundary splits cards", () => {
  assert.equal(startsTurn(msg("a", "assistant", 2, { starts_turn: true })), true);
  assert.equal(startsTurn(msg("a", "assistant", 2)), false);
  const messages = [
    msg("u1", "user", 1),
    msg("a1", "assistant", 2),
    msg("t2", "assistant", 3, { starts_turn: true }),
    msg("a3", "assistant", 4),
  ];
  const placed = placeCards(messages, [card("u1", 2), card("t2", 4)]);
  assert.deepEqual(placed.after.get(1).map((c) => c.prompt_id), ["u1"]);
  assert.deepEqual(placed.after.get(3).map((c) => c.prompt_id), ["t2"]);
  assert.deepEqual([...placed.withCard], [0, 1, 2, 3]);
});

test("an old card stays put when later live messages have seq 0", () => {
  // The old turn ends at seq 10; a later turn and its live echo have seq 0, which must not
  // catch the old card the way `seq <= end_seq` would.
  const messages = [
    msg("a0", "assistant", 10),
    msg("u2", "user", 11),
    msg("a2", "assistant", 12),
    msg("live", "assistant", 0),
  ];
  const placed = placeCards(messages, [card("u0", 10)]);
  assert.deepEqual(placed.after.get(0).map((c) => c.prompt_id), ["u0"]);
  assert.ok(placed.after.get(3) === undefined);
});

test("a live card for a long turn whose prompt is not loaded lands at its end", () => {
  const messages = [
    msg("a55", "assistant", 55),
    msg("a58", "assistant", 58),
    msg("a60", "assistant", 60),
    msg("u61", "user", 61),
    msg("live", "assistant", 0),
  ];
  const range = cardTurnRange(messages, card("u1", 60));
  assert.deepEqual(range, { start: 0, end: 2 });
  const placed = placeCards(messages, [card("u1", 60)]);
  assert.deepEqual(placed.after.get(2).map((c) => c.prompt_id), ["u1"]);
  assert.ok(!placed.withCard.has(3), "the next turn is not part of this card's body");

  // Without a next prompt the live reply of the same turn stays under the card.
  const tail = [msg("a58", "assistant", 58), msg("a60", "assistant", 60), msg("live", "assistant", 0)];
  const tailPlaced = placeCards(tail, [card("u1", 60)]);
  assert.deepEqual(tailPlaced.after.get(2).map((c) => c.prompt_id), ["u1"]);
});

test("a second card for the same prompt replaces the first", () => {
  const messages = [msg("u1", "user", 1), msg("a1", "assistant", 2)];
  const placed = placeCards(messages, [card("u1", 2, { files_more: 0 }), card("u1", 2, { files_more: 4 })]);
  assert.equal(placed.after.get(1).length, 1);
  assert.equal(placed.after.get(1)[0].files_more, 4);
});

test("a team member's card is its own feed item after the reply and broadcasts", () => {
  const thread = (messages, cards) => ({
    status: "idle",
    messages,
    liveText: "",
    liveThinking: null,
    permissions: [],
    hasOlder: false,
    cards,
  });
  const opened = {
    members: {
      m1: {
        handle: "neon",
        thread: thread(
          [
            msg("u1", "user", 1),
            msg("a1", "assistant", 2, { body: "done\n" }),
            msg("u2", "user", 3),
            msg("a2", "assistant", 4, { body: "second\n" }),
          ],
          { u1: card("u1", 2), u2: card("u2", 4) },
        ),
      },
      m2: {
        handle: "opus",
        thread: thread([msg("u3", "user", 5), msg("a3", "assistant", 6)], {}),
      },
    },
    teamMessages: [
      { id: "t1", seq: 1, sender_handle: null, targets: [], text: "go", created_at: 1 },
      { id: "t2", seq: 2, sender_handle: "neon", targets: [], text: "noted", created_at: 3 },
    ],
  };
  const feed = placeTeamCards(opened, buildTeamFeed(opened));
  const kinds = feed.map((f) => f.kind);
  const first = feed.findIndex((f) => f.kind === "card" && f.card.prompt_id === "u1");
  assert.ok(first > 0);
  assert.equal(feed[first - 1].kind, "member", "directly after neon's reply");
  const second = feed.findIndex((f) => f.kind === "card" && f.card.prompt_id === "u2");
  assert.ok(second > first);
  assert.equal(feed[second - 1].id, "m1:a2");
  assert.ok(kinds.includes("card"));
  const ids = teamCardMessageIds(opened);
  assert.ok(ids.has("m1:a1") && ids.has("m1:a2"));
  assert.ok(!ids.has("m2:a3"));
  assert.equal(feed.find((f) => f.id === "m1:a1").body, "done");
});

test("a broadcast-only reply keeps its card in the Team feed", () => {
  const thread = (messages, cards) => ({
    status: "idle",
    messages,
    liveText: "",
    liveThinking: null,
    permissions: [],
    hasOlder: false,
    cards,
  });
  const opened = {
    members: {
      m1: {
        handle: "neon",
        thread: thread(
          [
            msg("u1", "user", 1),
            msg("a1", "assistant", 2, { text: '<broadcast to="#m2">over to you</broadcast>' }),
          ],
          { u1: card("u1", 2) },
        ),
      },
    },
    teamMessages: [
      { id: "t1", seq: 1, sender_handle: null, targets: [], text: "go", created_at: 1 },
      { id: "t2", seq: 2, sender_handle: "neon", targets: ["m2"], text: "over to you", created_at: 2 },
    ],
  };
  const base = buildTeamFeed(opened);
  assert.ok(!base.some((f) => f.kind === "member"), "the reply itself has no feed item");
  const feed = placeTeamCards(opened, base);
  const at = feed.findIndex((f) => f.kind === "card");
  assert.ok(at >= 0, "the card is still a feed item");
  assert.equal(feed[at].handle, "neon");
  assert.equal(feed[at].sessionId, "m1");
  assert.equal(feed[at - 1].kind, "broadcast");
  assert.equal(feed[at].card.prompt_id, "u1");
});

test("snapshots, deltas and older pages carry cards, and an old desktop snapshot still opens", () => {
  const old = reduce(initialState, {
    type: "session_snapshot",
    id: "s",
    kind: "single",
    messages: [msg("u1", "user", 1), msg("a1", "assistant", 2)],
  });
  assert.deepEqual(old.opened.thread.cards, {});
  assert.equal(old.opened.staleBefore, null);
  assert.equal(old.opened.thread.messages[1].body, undefined);

  let state = reduce(old, { type: "hello", xade_version: "0.57.0", protocol_version: 6 });
  state = reduce(state, {
    type: "session_snapshot",
    id: "s",
    kind: "single",
    messages: [msg("u1", "user", 1), msg("a1", "assistant", 2, { body: "done\n" })],
    cards: [card("u1", 2, { files_more: 1 })],
  });
  assert.equal(state.opened.thread.cards.u1.files_more, 1);
  state = reduce(state, {
    type: "session_event",
    id: "s",
    kind: "single",
    event: { type: "card", card: card("u1", 2, { files_more: 3 }) },
  });
  assert.equal(state.opened.thread.cards.u1.files_more, 3);
  assert.deepEqual(
    Object.keys(state.opened.thread.cards),
    ["u1"],
    "same prompt replaced in place",
  );

  state = reduce(state, {
    type: "older",
    id: "s",
    kind: "single",
    pages: [
      {
        messages: [msg("u0", "user", -1), msg("a0", "assistant", 0)],
        cards: [card("u0", 0)],
        has_older: false,
      },
    ],
  });
  assert.equal(state.opened.thread.cards.u0.prompt_id, "u0");
  assert.equal(state.opened.thread.cards.u1.files_more, 3);
});

test("shown check status applies staleness only to observed passes strictly before the time", () => {
  const at = 1000;
  const passed = (started_at, status = "passed") => ({ status, name: "tests", description: "", started_at });
  assert.equal(shownCheckStatus(passed(900), 1000), "out_of_date");
  assert.equal(shownCheckStatus(passed(1000), 1000), "passed");
  assert.equal(shownCheckStatus(passed(1100), 1000), "passed");
  assert.equal(shownCheckStatus(passed(900, "passed_reported"), 1000), "out_of_date");
  assert.equal(shownCheckStatus(passed(900, "failed"), 1000), "failed");
  assert.equal(shownCheckStatus(passed(900, "not_run"), 1000), "not_run");
  assert.equal(shownCheckStatus(passed(null), 1000), "passed");
  assert.equal(shownCheckStatus(passed(900), null), "passed");
});

test("a live stale_before delta turns a shown card's pass out of date", () => {
  let state = reduce(initialState, {
    type: "session_snapshot",
    id: "s",
    kind: "single",
    messages: [msg("u1", "user", 1), msg("a1", "assistant", 2)],
    cards: [
      card("u1", 2, {
        checks: [
          { status: "passed", name: "unit tests", description: "", started_at: 1500 },
          { status: "failed", name: "page check", description: "", started_at: 1500 },
        ],
      }),
    ],
    stale_before: 1000,
  });
  assert.equal(state.opened.staleBefore, 1000);
  const shown = () =>
    state.opened.thread.cards.u1.checks.map((c) => shownCheckStatus(c, state.opened.staleBefore));
  assert.deepEqual(shown(), ["passed", "failed"]);
  state = reduce(state, {
    type: "session_event",
    id: "s",
    kind: "single",
    event: { type: "stale_before", at: 2000 },
  });
  assert.equal(state.opened.staleBefore, 2000);
  assert.deepEqual(shown(), ["out_of_date", "failed"]);
});

test("a card delta for a team member lands on that member's thread", () => {
  let state = reduce(
    { ...initialState, sessions: [] },
    {
      type: "session_snapshot",
      id: "t",
      kind: "multi",
      messages: [],
      member_snapshots: [
        {
          session_id: "m1",
          handle: "neon",
          status: "idle",
          messages: [msg("u1", "user", 1), msg("a1", "assistant", 2, { body: "done\n" })],
          cards: [],
          pending_permissions: [],
        },
      ],
    },
  );
  state = reduce(state, {
    type: "session_event",
    id: "t",
    kind: "multi",
    event: { type: "card", member_id: "m1", card: card("u1", 2) },
  });
  assert.equal(state.opened.members.m1.thread.cards.u1.prompt_id, "u1");
  const open = {
    id: "t",
    kind: "multi",
    ...state.opened,
  };
  const older = applyOlder(open, [
    {
      thread: "m1",
      messages: [msg("u0", "user", -1)],
      cards: [card("u0", -1)],
      has_older: false,
    },
  ]);
  assert.equal(older.members.m1.thread.cards.u0.prompt_id, "u0");
  assert.equal(older.members.m1.thread.cards.u1.prompt_id, "u1");
});


test("a closed card counts its checks by status in a fixed order", () => {
  const check = (status, name, started_at = null) => ({ status, name, description: "", started_at });
  const checks = [
    check("not_run", "a"),
    check("stopped", "b"),
    check("ran", "c"),
    check("not_confirmed", "d"),
    check("passed_reported", "e"),
    check("passed", "old", 1),
    check("passed", "new", 9),
    check("running", "f"),
    check("failed", "g"),
    check("passed", "newer", 10),
  ];
  assert.deepEqual(checkGroups(checks, 5), [
    { state: "failed", names: ["g"] },
    { state: "running", names: ["f"] },
    { state: "passed", names: ["new", "newer"] },
    { state: "out_of_date", names: ["old"] },
    { state: "not_confirmed", names: ["c", "d", "e"] },
    { state: "stopped", names: ["b"] },
    { state: "not_run", names: ["a"] },
  ]);
  assert.deepEqual(checkGroups([], 5), []);
});

test("a new desktop snapshot with image ids opens and old-style messages stay plain", () => {
  const state = reduce(initialState, {
    type: "session_snapshot",
    id: "s",
    kind: "single",
    messages: [
      msg("u1", "user", 1, { images: ["i1"] }),
      msg("a1", "assistant", 2, { text: "![a](xade-image:i1)", body: "![a](xade-image:i1)" }),
    ],
    cards: [card("u1", 2, { picture: "i2", picture_before: "i0" })],
  });
  assert.deepEqual(state.opened.thread.messages[0].images, ["i1"]);
  assert.equal(state.opened.thread.cards.u1.picture, "i2");
  assert.equal(state.opened.thread.cards.u1.picture_before, "i0");
  const older = reduce(initialState, {
    type: "session_snapshot",
    id: "s",
    kind: "single",
    messages: [msg("u1", "user", 1), msg("a1", "assistant", 2, { text: "![a](https://example.com/a.png)" })],
  });
  assert.equal(older.opened.thread.messages[0].images, undefined);
  assert.equal(older.opened.thread.messages[1].text, "![a](https://example.com/a.png)");
});

test("a page that does not know image messages or fields still opens new desktop snapshots", () => {
  const state = reduce(initialState, {
    type: "session_snapshot",
    id: "s",
    kind: "single",
    messages: [msg("u1", "user", 1, { images: ["i1"] }), msg("a1", "assistant", 2, { text: "![a](xade-image:i1)" })],
    cards: [card("u1", 2, { picture: "i2" })],
    stale_before: 5,
  });
  assert.equal(state.opened.thread.messages.length, 2);
  // Unknown host messages (image/image_failed) are ignored by the fold.
  assert.deepEqual(reduce(state, { type: "image", image_id: "i1", full: false, width: 1, height: 1, mime: "image/png", data: "AA==" }), state);
  assert.deepEqual(reduce(state, { type: "image_failed", image_id: "i1", full: false }), state);
});

test("a running check is shown as running", () => {
  const check = (status) => ({ status, name: status, description: "" });
  assert.equal(shownCheckStatus(check("running"), 1000), "running");
});

test("files_before separates lockfile edits from source edits during a run", () => {
  const check = (started_at, ended_at) => ({
    status: "passed",
    name: "tests",
    description: "",
    started_at,
    ended_at,
  });
  const run = check(1000, 2000);
  // A Cargo.lock rewritten during the run: stale_before moved, files_before stayed.
  assert.equal(shownCheckStatus(run, 1500, 1000), "passed");
  // A lockfile edit after the run ended.
  assert.equal(shownCheckStatus(run, 2500, 1000), "out_of_date");
  // A source edit during the run: files_before moved.
  assert.equal(shownCheckStatus(run, 1500, 1500), "out_of_date");
  // Ends exactly at stale_before is not before it.
  assert.equal(shownCheckStatus(run, 2000, 1000), "passed");
  // Without the new fields, the old rule still applies.
  assert.equal(shownCheckStatus(check(900, 1000), 1000), "out_of_date");
  assert.equal(shownCheckStatus(check(1000, 2000), 1000), "passed");
  assert.equal(shownCheckStatus({ status: "passed", name: "tests", description: "", started_at: 900 }, 1000), "out_of_date");
});

test("snapshots and stale deltas carry files_before to the page", () => {
  let state = reduce(initialState, {
    type: "session_snapshot",
    id: "s",
    kind: "single",
    messages: [msg("u1", "user", 1), msg("a1", "assistant", 2)],
    cards: [
      card("u1", 2, {
        checks: [
          { status: "passed", name: "tests", description: "", started_at: 1000, ended_at: 2000 },
        ],
      }),
    ],
    stale_before: 1500,
    files_before: 1000,
  });
  assert.equal(state.opened.staleBefore, 1500);
  assert.equal(state.opened.filesBefore, 1000);
  const shown = () =>
    state.opened.thread.cards.u1.checks.map((c) =>
      shownCheckStatus(c, state.opened.staleBefore, state.opened.filesBefore),
    );
  assert.deepEqual(shown(), ["passed"]);

  state = reduce(state, {
    type: "session_event",
    id: "s",
    kind: "single",
    event: { type: "stale_before", at: 2500, files_before: 1000 },
  });
  assert.equal(state.opened.staleBefore, 2500);
  assert.equal(state.opened.filesBefore, 1000);
  assert.deepEqual(shown(), ["out_of_date"]);

  // An older desktop sends only stale_before; files_before falls back to it.
  state = reduce(state, {
    type: "session_event",
    id: "s",
    kind: "single",
    event: { type: "stale_before", at: 1200 },
  });
  assert.equal(state.opened.filesBefore, null);
  assert.equal(
    shownCheckStatus(state.opened.thread.cards.u1.checks[0], state.opened.staleBefore, state.opened.filesBefore),
    "out_of_date",
  );
});
