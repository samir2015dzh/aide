import { test } from "node:test";
import assert from "node:assert/strict";
import { withEarlier, withLater } from "./eventPages.ts";

// 工单 #291 #15: the read-only session pages keep each event once, whatever order the pages come in.
const ev = (...seqs: number[]) => seqs.map((s) => ({ seq: BigInt(s) }));
const seqs = (es: { seq: bigint }[]) => es.map((e) => Number(e.seq));

test("an earlier page goes first, once", () => {
  const held = ev(5, 6, 7);
  const once = withEarlier(held, ev(2, 3, 4), 5n);
  assert.deepEqual(seqs(once), [2, 3, 4, 5, 6, 7]);
  // The same page again (a second click answered late): nothing changes.
  assert.equal(withEarlier(once, ev(2, 3, 4), 5n), once);
});

test("an earlier page read before the transcript was read again is dropped", () => {
  const held = ev(10, 11);
  assert.equal(withEarlier(held, ev(2, 3, 4), 5n), held);
});

test("an earlier page overlapping what is held adds only the older events", () => {
  assert.deepEqual(seqs(withEarlier(ev(5, 6), ev(3, 4, 5, 6), 5n)), [3, 4, 5, 6]);
});

test("what came since goes after, once", () => {
  const held = ev(1, 2, 3);
  assert.deepEqual(seqs(withLater(held, ev(3, 4, 5))), [1, 2, 3, 4, 5]);
  assert.equal(withLater(held, ev(2, 3)), held);
  assert.deepEqual(seqs(withLater([], ev(1, 2))), [1, 2]);
});
