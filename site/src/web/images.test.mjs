import assert from "node:assert/strict";
import test from "node:test";
import { ImageLoader, MAX_IMAGE_LOADS, MAX_IMAGE_URLS, canLoadImages, xadeImageId } from "./images.ts";

const reply = (id, full = false, bytes = "AA==") => ({
  type: "image",
  image_id: id,
  full,
  width: 2,
  height: 1,
  mime: "image/png",
  data: bytes,
});

function loader() {
  const sent = [];
  const urls = new Map();
  let n = 0;
  let revoked = 0;
  const images = new ImageLoader((m) => sent.push(m), {
    createObjectURL: (blob) => {
      const url = `blob:test/${++n}`;
      urls.set(url, blob.size);
      return url;
    },
    revokeObjectURL: (url) => {
      urls.delete(url);
      revoked++;
    },
  });
  return { images, sent, urls, revoked: () => revoked };
}

test("only xade-image URLs name an image the page may load", () => {
  assert.equal(xadeImageId("xade-image:i12"), "i12");
  assert.equal(xadeImageId("https://example.com/a.png"), null);
  assert.equal(xadeImageId("http://example.com/a.png"), null);
  assert.equal(xadeImageId("data:image/png;base64,AAAA"), null);
  assert.equal(xadeImageId("xade-image:"), null);
  assert.equal(xadeImageId("xade-image:../secret"), null);
  assert.equal(xadeImageId("xade-image:https://example.com/x.png"), null);
  assert.equal(xadeImageId(undefined), null);
});

test("at most two image loads run at once and a result starts the next", () => {
  const { images, sent } = loader();
  images.request("a");
  images.request("b");
  images.request("c");
  assert.equal(sent.length, MAX_IMAGE_LOADS);
  assert.deepEqual(sent.map((m) => m.image_id), ["a", "b"]);
  assert.equal(images.get("c").status, "queued");
  images.settle(reply("a"));
  assert.equal(sent.length, 3);
  assert.equal(sent[2].image_id, "c");
  assert.equal(images.get("a").status, "ready");
  assert.equal(images.get("c").status, "loading");
});

test("a failed image reports failure and does not retry forever", () => {
  const { images, sent } = loader();
  images.request("a");
  assert.equal(images.settle({ type: "image_failed", image_id: "a", full: false }), true);
  assert.equal(images.get("a").status, "failed");
  images.request("a");
  assert.equal(sent.length, 1);
  assert.equal(images.get("a").status, "failed");
});

test("the newest forty blob URLs are kept and older ones revoked", () => {
  const { images, urls, revoked } = loader();
  for (let i = 0; i < MAX_IMAGE_URLS + 3; i++) {
    images.request(`i${i}`);
    images.settle(reply(`i${i}`));
  }
  assert.equal(urls.size, MAX_IMAGE_URLS);
  assert.equal(revoked(), 3);
  assert.equal(images.get("i0"), undefined);
  assert.equal(images.get("i1"), undefined);
  assert.equal(images.get("i2"), undefined);
  assert.equal(images.get("i3").status, "ready");
  // Clearing the link revokes every remaining blob URL.
  images.clear();
  assert.equal(urls.size, 0);
  assert.equal(images.get("i3"), undefined);
});

test("preview and full views are separate entries for the same image id", () => {
  const { images, sent } = loader();
  images.request("a", false);
  images.request("a", true);
  assert.equal(sent.length, 2);
  assert.deepEqual(sent.map((m) => m.full), [false, true]);
  images.settle(reply("a", false));
  assert.equal(images.get("a", false).status, "ready");
  assert.equal(images.get("a", true).status, "loading");
  images.settle(reply("a", true));
  assert.equal(images.get("a", true).status, "ready");
});

test("a path or URL in an image id is refused before any load is sent", () => {
  const sent = [];
  const images = new ImageLoader((m) => sent.push(m));
  images.request("../secret.png");
  images.request("https://example.com/a.png");
  assert.equal(sent.length, 0);
  assert.equal(images.get("../secret.png").status, "failed");
  assert.equal(images.get("https://example.com/a.png").status, "failed");
});

test("with protocol 5 no load_image is sent; with protocol 6 it is", () => {
  const sent5 = [];
  const desk5 = new ImageLoader((m) => sent5.push(m), { canLoad: () => canLoadImages(5) });
  desk5.request("i1", false);
  assert.equal(sent5.length, 0);
  assert.equal(desk5.get("i1").status, "failed");

  const sent6 = [];
  const desk6 = new ImageLoader((m) => sent6.push(m), { canLoad: () => canLoadImages(6) });
  desk6.request("i1", false);
  assert.deepEqual(sent6, [{ type: "load_image", image_id: "i1", full: false }]);
  assert.equal(desk6.get("i1").status, "loading");
});

test("a failed full view does not settle the preview of the same id", () => {
  const { images } = loader();
  images.request("a", false);
  images.request("a", true);
  images.settle({ type: "image_failed", image_id: "a", full: true });
  assert.equal(images.get("a", true).status, "failed");
  assert.equal(images.get("a", false).status, "loading");
  images.settle(reply("a", false));
  assert.equal(images.get("a", false).status, "ready");
  assert.equal(images.get("a", true).status, "failed");
});
