// Run with `node --test site/src/web/codec.test.mjs` (Node type stripping, no extra packages).
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  b64urlDecode,
  DEFAULT_WORKER_URL,
  b64urlEncode,
  formatSas,
  packAnswer,
  packAnswerBytes,
  packOffer,
  packOfferBytes,
  QR_BASE_URL,
  sasCode,
  tokenHex,
  unpackAnswer,
  unpackAnswerBytes,
  unpackOffer,
  unpackOfferBytes,
} from "./codec.ts";
import { answerToSdp, offerToSdp, parseAnswerSdp } from "./sdp.ts";
import { HEARTBEAT_MS, LIVENESS_MS, Link, RESUME_GRACE_MS, RESUME_MAX_MS, STALE_MS } from "./rtc.ts";
import { buildTeamFeed } from "./team.ts";
import { Chunker, MAX_CHUNK_PAYLOAD, MAX_MESSAGE, MAX_FRAME_SIZE, Reassembler, STALE_AFTER_MS } from "./chunk.ts";

const fx = (name) => new Uint8Array(readFileSync(new URL(`./fixtures/${name}`, import.meta.url)));
const fxText = (name) => readFileSync(new URL(`./fixtures/${name}`, import.meta.url), "utf8");

// The same sample as crates/remote/src/payload.rs.
const sampleOffer = () => ({
  fingerprint: Uint8Array.from({ length: 32 }, (_, i) => i),
  ufrag: "aB3x",
  pwd: "0123456789abcdefghijKL",
  sessionToken: Uint8Array.from({ length: 16 }, (_, i) => 0xa0 + i),
  httpPort: 49152,
  udpPort: 50000,
  lanIps: ["192.168.1.23", "10.0.0.5"],
  srflx: { ip: "203.0.113.42", port: 51234 },
  worker: null,
});
const sampleAnswer = () => ({
  fingerprint: Uint8Array.from({ length: 32 }, (_, i) => 0xff - i),
  ufrag: "wxyz",
  pwd: "ABCDEFGHIJKLMNOPQRSTuv+/",
  candidates: [{ ip: "192.168.1.77", port: 40001 }],
});

test("offer matches the Rust golden bytes and round-trips", () => {
  const bytes = packOfferBytes(sampleOffer());
  assert.deepEqual(bytes, fx("offer.bin"));
  assert.deepEqual(unpackOfferBytes(fx("offer.bin")), sampleOffer());
  assert.deepEqual(unpackOffer(packOffer(sampleOffer())), sampleOffer());
  assert.equal(tokenHex(sampleOffer()).slice(0, 6), "a0a1a2");
  assert.ok(!packOffer(sampleOffer()).includes("="));
  assert.ok((QR_BASE_URL + packOffer(sampleOffer())).startsWith("https://xadecode.com/remote/#"));
});

test("offer carries the optional worker", () => {
  const base = packOfferBytes(sampleOffer());
  const dflt = { ...sampleOffer(), worker: DEFAULT_WORKER_URL };
  const bytes = packOfferBytes(dflt);
  assert.equal(bytes.length, base.length + 1);
  assert.equal(bytes[base.length], 1);
  assert.deepEqual(unpackOfferBytes(bytes), dflt);
  const custom = { ...sampleOffer(), worker: "http://127.0.0.1:8787" };
  const cb = packOfferBytes(custom);
  assert.equal(cb.length, base.length + 2 + 21);
  assert.deepEqual(unpackOfferBytes(cb), custom);
  assert.deepEqual(unpackOffer(packOffer(custom)), custom);
  // A cut anywhere inside the field is rejected; cut before it is a plain old offer.
  for (let n = base.length + 1; n < cb.length; n++) assert.throws(() => unpackOfferBytes(cb.slice(0, n)), `len ${n}`);
  assert.deepEqual(unpackOfferBytes(cb.slice(0, base.length)), sampleOffer());
  const withByte = (b, i, v) => Uint8Array.from(b, (x, j) => (j === i ? v : x));
  assert.throws(() => unpackOfferBytes(withByte(cb, base.length, 3)), "bad flag");
  assert.throws(() => unpackOfferBytes(withByte(cb, base.length + 1, 0)), "empty url");
  assert.throws(() => unpackOfferBytes(withByte(cb, base.length + 1, 201)), "url too long");
  assert.throws(() => unpackOfferBytes(Uint8Array.from([...bytes, 0])), "trailing byte");
  assert.throws(() => unpackOfferBytes(Uint8Array.from([...base, 2, 2, 0xff, 0xfe])), "not UTF-8");
  assert.throws(() => packOffer({ ...sampleOffer(), worker: "https://" + "a".repeat(200) }));
  assert.throws(() => packOffer({ ...sampleOffer(), worker: "" }));
});

test("answer matches the Rust golden bytes and round-trips", () => {
  assert.deepEqual(packAnswerBytes(sampleAnswer()), fx("answer.bin"));
  assert.deepEqual(unpackAnswerBytes(fx("answer.bin")), sampleAnswer());
  assert.deepEqual(unpackAnswer(packAnswer(sampleAnswer())), sampleAnswer());
  const none = { ...sampleAnswer(), candidates: [] };
  assert.deepEqual(unpackAnswer(packAnswer(none)), none);
});

test("malformed payloads are rejected", () => {
  const good = fx("offer.bin");
  // Cut right after the addresses is the pre-STUN format: valid, with no public address.
  const legacy = 88;
  for (let n = 0; n < good.length; n++) {
    if (n !== legacy) assert.throws(() => unpackOfferBytes(good.slice(0, n)), `len ${n}`);
  }
  assert.deepEqual(unpackOfferBytes(good.slice(0, legacy)), { ...sampleOffer(), srflx: null });
  assert.throws(() => unpackOfferBytes(Uint8Array.from(good, (b, j) => (j === legacy ? 2 : b))));
  assert.equal(packOfferBytes({ ...sampleOffer(), srflx: null }).length, legacy + 1);
  const withByte = (bytes, i, v) => Uint8Array.from(bytes, (b, j) => (j === i ? v : b));
  assert.throws(() => unpackOfferBytes(withByte(good, 0, 2)));
  assert.throws(() => unpackOfferBytes(Uint8Array.from([...good, 0])));
  assert.throws(() => unpackOfferBytes(withByte(good, 33, 0x21)));
  assert.throws(() => unpackOfferBytes(withByte(good, 79, 0)));
  assert.throws(() => unpackOfferBytes(withByte(good, 79, 4)));
  const ans = fx("answer.bin");
  for (let n = 0; n < ans.length; n++) assert.throws(() => unpackAnswerBytes(ans.slice(0, n)), `len ${n}`);
  assert.throws(() => unpackAnswerBytes(withByte(ans, 33, 3)));
  assert.throws(() => unpackAnswerBytes(withByte(ans, 33, 33)));
  assert.throws(() => unpackAnswerBytes(withByte(ans, 34, 0x80)));
  assert.throws(() => unpackAnswerBytes(withByte(ans, ans.length - 7, 5)));
  assert.throws(() => unpackOffer("not base64!!"));
  assert.throws(() => unpackOffer("A".repeat(4000)));
  assert.throws(() => b64urlDecode("QQ=="), "padding is not accepted");
  assert.throws(() => b64urlDecode("QR"), "non-canonical trailing bits");
  assert.equal(b64urlEncode(b64urlDecode("QQ")), "QQ");
  assert.throws(() => packOffer({ ...sampleOffer(), lanIps: [] }));
  assert.throws(() => packAnswer({ ...sampleAnswer(), ufrag: "abc" }));
  assert.throws(() => packAnswer({ ...sampleAnswer(), pwd: "short" }));
  assert.throws(() => packAnswer({ ...sampleAnswer(), candidates: Array(5).fill({ ip: "1.2.3.4", port: 1 }) }));
});

test("SDPs match the Rust golden files byte for byte", () => {
  assert.equal(offerToSdp(sampleOffer()), fxText("offer.sdp"));
  assert.equal(answerToSdp(sampleAnswer()), fxText("answer.sdp"));
  assert.ok(offerToSdp(sampleOffer()).includes("a=setup:actpass\r\n"));
});

test("a browser answer becomes the compact answer", () => {
  const a = sampleAnswer();
  const parsed = parseAnswerSdp(answerToSdp(a));
  assert.deepEqual(parsed, a);
  // mDNS, IPv6, tcp and relay candidates are dropped; duplicates are merged.
  const noisy =
    answerToSdp({ ...a, candidates: [] }) +
    [
      "a=candidate:1 1 udp 2113937151 3f2b1c9e-aaaa-bbbb-cccc-1234567890ab.local 51000 typ host",
      "a=candidate:2 1 udp 2113937151 fe80::1 51001 typ host",
      "a=candidate:3 1 tcp 1518280447 192.168.1.9 9 typ host tcptype active",
      "a=candidate:4 1 udp 41885439 203.0.113.9 51002 typ relay raddr 0.0.0.0 rport 0",
      "a=candidate:5 1 udp 2113937151 192.168.1.9 51003 typ host",
      "a=candidate:6 1 udp 2113937151 192.168.1.9 51003 typ host",
      "",
    ].join("\r\n");
  assert.deepEqual(parseAnswerSdp(noisy).candidates, [{ ip: "192.168.1.9", port: 51003 }]);
  // A public (server-reflexive) address is kept, even when four hosts come first.
  const crowded =
    answerToSdp({ ...a, candidates: [] }) +
    [
      ...[1, 2, 3, 4].map((i) => `a=candidate:${i} 1 udp 2113937151 192.168.1.${i} 5000${i} typ host`),
      "a=candidate:9 1 udp 1694498815 198.51.100.7 61000 typ srflx raddr 192.168.1.1 rport 50001",
      "",
    ].join("\r\n");
  const kept = parseAnswerSdp(crowded).candidates;
  assert.equal(kept.length, 4);
  assert.deepEqual(kept[3], { ip: "198.51.100.7", port: 61000 });
  assert.throws(() => parseAnswerSdp("v=0\r\n"));
});

test("sas code matches the Rust formula", async () => {
  const o = fx("offer.bin").slice(1, 33);
  const a = fx("answer.bin").slice(1, 33);
  const d = createHash("sha256").update(o).update(a).digest();
  assert.equal(await sasCode(o, a), d.readUInt32BE(0) % 10_000);
  assert.equal(await sasCode(o, a), await sasCode(o, a));
  assert.notEqual(await sasCode(o, a), await sasCode(a, o));
  assert.equal(formatSas(482), "0482");
  assert.equal(formatSas(0), "0000");
});

const data = (n) => Uint8Array.from({ length: n }, (_, i) => i % 251);

test("a slow but progressing frame is not stale", () => {
  const chunks = new Chunker().split(data(3 * MAX_CHUNK_PAYLOAD));
  const r = new Reassembler();
  assert.equal(r.push(chunks[0], 0), null);
  assert.equal(r.push(chunks[1], 20_000), null);
  assert.equal(r.push(chunks[2], 40_000)?.length, 3 * MAX_CHUNK_PAYLOAD);
});

test("every sent message fits 16 KiB with its header", () => {
  const out = new Chunker().split(data(100 * 1024));
  assert.ok(out.every((c) => c.length <= MAX_MESSAGE));
  assert.equal(out[0].length, MAX_MESSAGE);
});

test("chunker and reassembler round-trip every size", () => {
  for (const [n, chunks] of [
    [0, 1],
    [1, 1],
    [MAX_CHUNK_PAYLOAD, 1],
    [MAX_CHUNK_PAYLOAD + 1, 2],
    [100 * 1024, 7],
    [MAX_FRAME_SIZE, 257],
  ]) {
    const out = new Chunker().split(data(n));
    assert.equal(out.length, chunks, `size ${n}`);
    const r = new Reassembler();
    let whole = null;
    for (const c of out) whole = r.push(c);
    assert.deepEqual(whole, data(n));
    assert.equal(r.pending, 0);
  }
});

test("chunk header layout matches Rust", () => {
  const c = new Chunker();
  assert.deepEqual(c.split(new TextEncoder().encode("hi"))[0], Uint8Array.from([0, 0, 0, 0, 0, 0, 0, 1, 0, 104, 105]));
  assert.deepEqual(c.split(Uint8Array.of(1))[0].slice(0, 4), Uint8Array.of(0, 0, 0, 1));
  assert.throws(() => c.split(new Uint8Array(MAX_FRAME_SIZE + 1)));
});

test("interleaved and out-of-order chunks reassemble", () => {
  const c = new Chunker();
  const [a, b] = [data(40_000), data(50_000)];
  const ca = c.split(a);
  const cb = c.split(b);
  const r = new Reassembler();
  const done = [];
  for (const ch of [cb[2], ca[0], cb[0], ca[2], cb[3], ca[1], cb[1]]) {
    const f = r.push(ch);
    if (f) done.push(f);
  }
  assert.deepEqual(done, [a, b]);
});

test("corrupt chunks are rejected", () => {
  const hdr = (id, idx, cnt, flags, payload = []) => {
    const v = new DataView(new ArrayBuffer(9));
    v.setUint32(0, id);
    v.setUint16(4, idx);
    v.setUint16(6, cnt);
    v.setUint8(8, flags);
    return Uint8Array.from([...new Uint8Array(v.buffer), ...payload]);
  };
  const r = new Reassembler();
  assert.throws(() => r.push(new Uint8Array(8)));
  assert.throws(() => r.push(hdr(1, 0, 0, 0)));
  assert.throws(() => r.push(hdr(1, 2, 2, 0)));
  assert.throws(() => r.push(hdr(1, 0, 1, 1)));
  assert.throws(() => r.push(hdr(1, 0, 258, 0)));
  assert.throws(() => r.push(hdr(1, 0, 1, 0, new Array(MAX_MESSAGE + 1).fill(0))));
  // A peer from before the header counted toward 16 KiB still gets through.
  assert.deepEqual(r.push(hdr(9, 0, 1, 0, new Array(MAX_MESSAGE).fill(7))), new Uint8Array(MAX_MESSAGE).fill(7));
  assert.equal(r.push(hdr(2, 0, 2, 0, [1])), null);
  assert.throws(() => r.push(hdr(2, 0, 2, 0, [1])), "duplicate");
  assert.equal(r.pending, 0);
  assert.equal(r.push(hdr(2, 0, 2, 0, [1])), null);
  assert.throws(() => r.push(hdr(2, 1, 3, 0, [1])), "mismatched count");
  assert.equal(r.pending, 0);
  for (let id = 0; id < 8; id++) assert.equal(r.push(hdr(id, 0, 2, 0)), null);
  assert.throws(() => r.push(hdr(99, 0, 2, 0)), "too many incomplete");
});

test("stale incomplete frames are evicted", () => {
  const chunks = new Chunker().split(data(40_000));
  const r = new Reassembler();
  const t0 = 1_000;
  assert.equal(r.push(chunks[0], t0), null);
  const t1 = t0 + STALE_AFTER_MS + 1000;
  assert.equal(r.push(chunks[1], t1), null);
  assert.equal(r.pending, 1);
  assert.equal(r.push(chunks[2], t1), null, "the evicted first chunk never completes it");
});

test("an answer that is not a DTLS client is refused", () => {
  const passive = readFileSync(new URL("./fixtures/answer.sdp", import.meta.url), "utf8").replace("a=setup:active", "a=setup:passive");
  assert.throws(() => parseAnswerSdp(passive), /DTLS client/);
});

// ---- Link: a failed ICE state while waiting for the desktop's answer is not the end ----

function fakeLink(extra = {}) {
  const sent = [];
  const dc = { readyState: "connecting", bufferedAmount: 0, send: (c) => sent.push(c), close() {} };
  const pc = { connectionState: "connecting", close() {} };
  const events = [];
  const link = new Link({ pc, dc }, { onOpen: () => events.push("open"), onMessage() {}, onClose: () => events.push("close"), ...extra });
  const open = () => {
    dc.readyState = "open";
    dc.onopen();
  };
  const state = (s) => {
    pc.connectionState = s;
    pc.onconnectionstatechange();
  };
  return { link, events, sent, open, state, dc };
}

test("ICE failing before the channel opens neither closes the link nor mutes it", () => {
  const { link, events, sent, open, state } = fakeLink();
  state("failed");
  assert.deepEqual(events, []);
  open();
  assert.deepEqual(events, ["open"]);
  link.send({ type: "subscribe", id: "s", kind: "single" });
  assert.equal(sent.length, 1);
  link.close();
});

test("a failed connection gets a grace period and recovers in place", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { link, events, open, state, dc } = fakeLink();
  open();
  state("failed");
  t.mock.timers.tick(RESUME_GRACE_MS - 1_000);
  assert.deepEqual(events, ["open"], "the old connection is kept");
  state("connected");
  dc.onmessage(hostFrame({ type: "ping" }));
  t.mock.timers.tick(LIVENESS_MS - 1_000);
  assert.deepEqual(events, ["open"], "traffic on the same connection keeps it");
  link.close();
});

test("a failed connection that stays silent ends after the grace period", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { link, events, open, state } = fakeLink();
  open();
  state("failed");
  t.mock.timers.tick(RESUME_GRACE_MS + 1);
  assert.deepEqual(events, ["open", "close"]);
  link.close();
});

test("after a pause the link waits for the desktop's lagging data while the connection is up", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const { link, events, open, state, dc } = fakeLink();
  open();
  state("failed");
  state("connected");
  t.mock.timers.tick(RESUME_MAX_MS - 5_000);
  assert.deepEqual(events, ["open"], "a live connection is kept while its data catches up");
  dc.onmessage(hostFrame({ type: "ping" }));
  t.mock.timers.tick(LIVENESS_MS - 1_000);
  assert.deepEqual(events, ["open"]);
  link.close();
});

test("after a pause a connection that stays up but silent ends at the resume cap", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const { link, events, open, state } = fakeLink();
  open();
  state("failed");
  state("connected");
  t.mock.timers.tick(RESUME_MAX_MS + 2_001);
  assert.deepEqual(events, ["open", "close"]);
  link.close();
});

test("the page tells the desktop when it goes to the background and comes back", () => {
  const listeners = {};
  globalThis.document = {
    visibilityState: "visible",
    addEventListener: (ev, fn) => (listeners[ev] = fn),
    removeEventListener: (ev) => delete listeners[ev],
  };
  try {
    const { link, open, sent } = fakeLink();
    open();
    const types = () => {
      const r = new Reassembler();
      return sent.map((c) => JSON.parse(new TextDecoder().decode(r.push(c))).type);
    };
    document.visibilityState = "hidden";
    listeners.visibilitychange();
    assert.deepEqual(types(), ["pause"]);
    document.visibilityState = "visible";
    listeners.visibilitychange();
    assert.deepEqual(types(), ["pause", "resume"]);
    link.close();
  } finally {
    delete globalThis.document;
  }
});

test("coming back to a dropped or long-hidden link reads as reconnecting until the desktop answers", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const listeners = {};
  globalThis.document = {
    visibilityState: "visible",
    addEventListener: (ev, fn) => (listeners[ev] = fn),
    removeEventListener: (ev) => delete listeners[ev],
  };
  const away = (ms) => {
    document.visibilityState = "hidden";
    listeners.visibilitychange();
    t.mock.timers.tick(ms);
    document.visibilityState = "visible";
    listeners.visibilitychange();
  };
  try {
    const stale = [];
    const { link, open, state, dc } = fakeLink({ onStale: (s) => stale.push(s) });
    open();
    state("connected");
    away(1_000);
    assert.deepEqual(stale, [], "a short look away on a live link changes nothing");
    away(20_000);
    assert.deepEqual(stale, [true]);
    dc.onmessage(hostFrame({ type: "ping" }));
    assert.deepEqual(stale, [true, false]);
    state("failed");
    away(1_000);
    assert.deepEqual(stale, [true, false, true]);
    link.close();
  } finally {
    delete globalThis.document;
  }
});

test("a closed connection ends the link at once", () => {
  const { link, events, open, state } = fakeLink();
  open();
  state("closed");
  assert.deepEqual(events, ["open", "close"]);
  link.close();
});

function hostFrame(msg) {
  const [chunk] = new Chunker().split(new TextEncoder().encode(JSON.stringify(msg)));
  return { data: chunk.buffer };
}

test("a disconnect from the desktop closes the link at once", () => {
  const { link, events, open, dc } = fakeLink();
  open();
  dc.onmessage(hostFrame({ type: "disconnect", reason: "disconnected" }));
  assert.deepEqual(events, ["open", "close"]);
  link.close();
});

test("pings keep a quiet link alive and silence past the watchdog closes it", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { link, events, open, dc } = fakeLink();
  open();
  t.mock.timers.tick(LIVENESS_MS - 1_000);
  dc.onmessage(hostFrame({ type: "ping" }));
  t.mock.timers.tick(LIVENESS_MS - 1_000);
  assert.deepEqual(events, ["open"]);
  t.mock.timers.tick(1_001);
  assert.deepEqual(events, ["open", "close"]);
  link.close();
});

test("a quiet link pings, shows stale, recovers on traffic, and ends when silent", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const stale = [];
  const { link, events, open, dc, sent } = fakeLink({ onStale: (s) => stale.push(s) });
  open();
  const before = sent.length;
  t.mock.timers.tick(HEARTBEAT_MS);
  assert.equal(sent.length, before + 1, "a ping goes out after a short quiet");
  t.mock.timers.tick(STALE_MS - HEARTBEAT_MS);
  assert.deepEqual(stale, [true]);
  dc.onmessage(hostFrame({ type: "ping" }));
  assert.deepEqual(stale, [true, false], "traffic clears it");
  t.mock.timers.tick(LIVENESS_MS + 1);
  assert.deepEqual(events, ["open", "close"]);
  link.close();
});

test("a dropped path probes at once and ends within seconds when nothing answers", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const stale = [];
  const { link, events, open, state, sent } = fakeLink({ onStale: (s) => stale.push(s) });
  open();
  const before = sent.length;
  state("disconnected");
  assert.deepEqual(stale, [true]);
  assert.equal(sent.length, before + 1, "a ping goes out right away");
  t.mock.timers.tick(4_001);
  assert.deepEqual(events, ["open", "close"]);
  link.close();
});

test("the team feed merges prompts, member replies and broadcasts in order", () => {
  const msg = (id, role, text, created_at, seq) => ({ id, role, text, created_at, seq });
  const thread = (messages) => ({ status: "idle", messages, liveText: "", liveThinking: null, permissions: [] });
  const feed = buildTeamFeed({
    teamMessages: [
      { id: "t1", seq: 1, sender_handle: null, targets: ["a"], text: "hi team", created_at: 10 },
      { id: "t2", seq: 2, sender_handle: "a", targets: ["b"], text: "over to you", created_at: 12 },
    ],
    members: {
      s1: { handle: "a", thread: thread([msg("m1", "assistant", "on it", 12, 1), msg("m2", "tool_call", "x", 11, 2), msg("m3", "assistant", " ", 13, 3)]) },
      s2: { handle: "b", thread: thread([msg("m4", "assistant", "done", 14, 1)]) },
    },
  });
  assert.deepEqual(feed.map((f) => `${f.kind}:${f.text}`), ["user:hi team", "member:on it", "broadcast:over to you", "member:done"]);
});

test("progress follows the largest frame still arriving and its last chunk", () => {
  const r = new Reassembler();
  assert.equal(r.progress, null);
  const big = new Chunker().split(new Uint8Array(MAX_CHUNK_PAYLOAD * 4));
  r.push(big[0], 1_000);
  r.push(big[1], 2_000);
  assert.deepEqual(r.progress, { received: 2, count: 4, at: 2_000 });
  r.push(big[2], 3_000);
  assert.equal(r.push(big[3], 4_000)?.length, MAX_CHUNK_PAYLOAD * 4);
  assert.equal(r.progress, null);
});
