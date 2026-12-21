// Run with `node --test site/src/web/worker.test.mjs` (Node type stripping, no extra packages).
import assert from "node:assert/strict";
import test from "node:test";
import { b64urlDecode } from "./codec.ts";
import { iceGathered } from "./rtc.ts";
import { hearHostAddrs, openHostAddrs, postAnswer, postAnswerRetrying, sealAnswer, tokenFromHex, workerChannel } from "./worker.ts";

// The known answer crates/remote pins as well.
const token = Uint8Array.from({ length: 16 }, (_, i) => i);
const answer = b64urlDecode(
  "Af_-_fz7-vn49_b19PPy8fDv7u3s6-rp6Ofm5eTj4uHgBHd4eXoYQUJDREVGR0hJSktMTU5PUFFSU1R1disvAcCoAU2cQQ",
);
const ID = "f078a3836a24299521c5e4745dfa8ec39490b26a9cbf7841115d449774d48dc0";
const SEALED =
  "ERERERERERERERERfjNVj1eYlp9tauh7Y5O5eG2KpxPmfeqOq1M4QX3l82qnFnozOKLJMvaDMcjjvJt02GAX9lgwD8zoIeqxEGEg2BNqgLHADPmRZH3pUuEbQ1BzxvP2bRXeAWX0o-dQMg";

test("channel id matches the Rust known answer", async () => {
  const { id, key } = await workerChannel(token);
  assert.equal(id, ID);
  assert.equal(key.algorithm.name, "AES-GCM");
  assert.equal(key.algorithm.length, 256);
});

test("sealed answer matches the Rust known answer", async () => {
  const body = await sealAnswer(token, answer, 1_800_000_000_000, new Uint8Array(12).fill(0x11));
  assert.equal(body, SEALED);
  assert.match(body, /^[A-Za-z0-9_-]+$/);
  assert.ok(body.length <= 1024);
});

test("a reconnect token in hex becomes its 16 bytes", () => {
  assert.deepEqual(tokenFromHex("000102030405060708090a0b0c0d0e0f"), token);
  assert.equal(tokenFromHex("0102"), null);
  assert.equal(tokenFromHex("zz".repeat(16)), null);
});

const withFetch = async (stub, run) => {
  const real = globalThis.fetch;
  globalThis.fetch = stub;
  try {
    await run();
  } finally {
    globalThis.fetch = real;
  }
};

test("postAnswer posts the sealed body and is true only on 202", async () => {
  const calls = [];
  await withFetch(
    async (url, init) => {
      calls.push({ url, init });
      return new Response(null, { status: 202 });
    },
    async () => {
      assert.equal(await postAnswer("https://relay.example.dev/", token, answer), true);
    },
  );
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, `https://relay.example.dev/m/${ID}`);
  assert.equal(calls[0].init.method, "POST");
  assert.deepEqual(calls[0].init.headers, { "Content-Type": "text/plain" });
  assert.equal(calls[0].init.keepalive, true);
  assert.ok(calls[0].init.signal instanceof AbortSignal);
  assert.match(calls[0].init.body, /^[A-Za-z0-9_-]+$/);
  // Fresh nonce each time: the body is the nonce, then ciphertext of 8 + 100-odd bytes and a tag.
  assert.equal(b64urlDecode(calls[0].init.body).length, 12 + 8 + answer.length + 16);
});

test("postAnswer is false on any other status or a failure, and never throws", async () => {
  for (const status of [200, 400, 404, 429, 500]) {
    await withFetch(
      async () => new Response(null, { status }),
      async () => assert.equal(await postAnswer("https://relay.example.dev", token, answer), false, `${status}`),
    );
  }
  await withFetch(
    async () => {
      throw new TypeError("network down");
    },
    async () => assert.equal(await postAnswer("https://relay.example.dev", token, answer), false),
  );
});

// The desktop's reply, pinned by crates/remote as well.
const REPLY_ID = "c10cddba7cb2da3ad9d37f9179216fec7275eb7ed05dd20c4a3dac00c2e05ca4";
const REPLY = "IiIiIiIiIiIiIiIiMt45qXrrdItJYYgazJx72w42qUSsp4u4YMA2zBTwRuH3kJBUQA";
const NOW = 1_800_000_000_000;
const ADDRS = [
  { ip: "203.0.113.7", port: 56077 },
  { ip: "203.0.113.7", port: 41000 },
];

test("the desktop's reply opens to its current addresses, only when intact, fresh and a reply", async () => {
  assert.equal((await workerChannel(token)).replyId, REPLY_ID);
  assert.deepEqual(await openHostAddrs(token, REPLY, NOW), ADDRS);
  assert.equal(await openHostAddrs(token, REPLY, NOW + 6 * 60_000), null);
  assert.equal(await openHostAddrs(new Uint8Array(16), REPLY, NOW), null);
  assert.equal(await openHostAddrs(token, `A${REPLY.slice(1)}`, NOW), null);
  assert.equal(await openHostAddrs(token, SEALED, NOW), null);
  assert.equal(await openHostAddrs(token, "", NOW), null);
});

test("hearHostAddrs listens on the reply channel and stops when told", async (t) => {
  const sockets = [];
  const real = globalThis.WebSocket;
  globalThis.WebSocket = class {
    constructor(url) {
      this.url = url;
      sockets.push(this);
    }
    close() {
      this.closed = true;
      this.onclose?.();
    }
  };
  t.after(() => {
    globalThis.WebSocket = real;
  });
  t.mock.method(Date, "now", () => NOW);
  let stop;
  const addrs = await new Promise((resolve) => {
    stop = hearHostAddrs("https://relay.example.dev/", token, resolve);
    const wait = setInterval(() => {
      if (!sockets[0]?.onmessage) return;
      clearInterval(wait);
      sockets[0].onmessage({ data: REPLY });
    }, 1);
  });
  assert.equal(sockets[0].url, `wss://relay.example.dev/m/${REPLY_ID}`);
  assert.deepEqual(addrs, ADDRS);
  stop();
  assert.equal(sockets[0].closed, true);
  assert.equal(sockets.length, 1);
});

test("a post that fails while the network switches is tried again, until stopped", async () => {
  let calls = 0;
  const flaky = async () => {
    calls += 1;
    if (calls === 1) throw new TypeError("network changed");
    return new Response(null, { status: 202 });
  };
  await withFetch(flaky, async () => {
    assert.equal(await postAnswerRetrying("https://relay.example.dev", token, answer, () => false), true);
    assert.equal(calls, 2);
    assert.equal(await postAnswerRetrying("https://relay.example.dev", token, answer, () => true), false);
    assert.equal(calls, 2);
  });
});

test("a reconnect waits for a slow public address; a first pairing does not", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const gather = async (needPublic) => {
    const pc = Object.assign(new EventTarget(), { iceGatheringState: "gathering", localDescription: { sdp: "" } });
    const s = { pc, done: false };
    void iceGathered(pc, needPublic).then(() => (s.done = true));
    return s;
  };
  const settle = () => new Promise((r) => setImmediate(r));
  const pairing = await gather(false);
  const back = await gather(true);
  const silent = await gather(true);
  t.mock.timers.tick(1_500);
  await settle();
  assert.deepEqual([pairing.done, back.done, silent.done], [true, false, false]);
  back.pc.localDescription.sdp = "a=candidate:1 1 udp 1 198.51.100.24 5000 typ srflx raddr 0.0.0.0 rport 0";
  back.pc.dispatchEvent(new Event("icecandidate"));
  await settle();
  assert.deepEqual([back.done, silent.done], [true, false]);
  t.mock.timers.tick(4_500);
  await settle();
  assert.equal(silent.done, true);
});
