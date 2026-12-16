import { test } from "node:test";
import assert from "node:assert/strict";
import { clipAppend, clippedText, emptyClip, type Clipped } from "./outputClip.ts";

const feed = (chunks: string[], head: number, tail: number): Clipped => chunks.reduce((c, x) => clipAppend(c, x, head, tail), emptyClip);

test("clipAppend: a short output is kept whole, however it comes (工单 #291 #30)", () => {
  const c = feed(["ab", "cd", "e"], 4, 4);
  assert.deepEqual(c, { head: "abcd", tail: "e", cut: 0 });
  assert.equal(clippedText(c, () => "!"), "abcde");
});

test("clipAppend: a long one keeps its head and its tail, and counts what went between", () => {
  const text = "0123456789abcdefghij";
  const c = feed(text.match(/.{1,3}/g)!, 4, 5);
  assert.equal(c.head, "0123");
  assert.equal(c.tail, "fghij");
  assert.equal(c.cut, text.length - 9);
  assert.equal(clippedText(c, (n) => `[${n}]`), "0123\n[11]\nfghij");
  // The same in one chunk.
  assert.deepEqual(feed([text], 4, 5), c);
});

test("clipAppend: a character of two halves is never cut in two", () => {
  const c = feed(["ab😀", "cd😀ef"], 3, 3);
  assert.equal(c.head, "ab");
  for (const s of [c.head, c.tail]) assert.ok(!/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.test(s), s);
});
