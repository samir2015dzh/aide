import assert from "node:assert/strict";
import { test } from "node:test";
import { eventSegment, eventSegmentMost, joinEarlier, joinTail, readsOn, readsTail, shownOf, unbroken, type Segment, type Sequenced } from "./segments.ts";

const ev = (seq: number, kind = "toolCall", text = "words"): Sequenced => ({ seq: BigInt(seq), kind: { case: kind, value: { text } } });
const run = (from: number, to: number, kind?: string) => Array.from({ length: to - from + 1 }, (_, i) => ev(from + i, kind));
const seqs = (s: Sequenced[]) => s.map((e) => Number(e.seq));

test("opening reads a long conversation's last segment, a short one as before", () => {
  assert.equal(readsTail(0n, 5000n), true);
  assert.equal(readsTail(0n, 0n), true); // not known how long: no more than a segment either way
  assert.equal(readsTail(0n, BigInt(eventSegment)), false);
  // Held: goes on after it, unless more than a segment came since.
  assert.equal(readsTail(1000n, 1000n), false);
  assert.equal(readsTail(1000n, 0n), false);
  assert.equal(readsTail(1000n, 1000n + BigInt(eventSegment)), false);
  assert.equal(readsTail(1000n, 1001n + BigInt(eventSegment)), true);
});

test("the last segment joins what was held, or stands alone past a gap", () => {
  const held = { events: run(701, 950), whole: false };
  assert.deepEqual(seqs(joinTail(held, run(900, 1100), true).events), seqs(run(701, 1100)));
  assert.deepEqual(joinTail(held, run(951, 1100), true).events.length, 400);
  const far = joinTail({ events: run(1, 100), whole: true }, run(301, 500), true);
  assert.deepEqual([seqs(far.events)[0], far.events.length, far.whole], [301, 200, false]);
  assert.equal(joinTail({ events: run(1, 100), whole: true }, run(101, 300), true).whole, true);
  assert.equal(joinTail({ events: [], whole: false }, run(1, 30), false).whole, true);
  assert.equal(joinTail({ events: [], whole: false }, [], false).whole, true); // nothing written yet
});

test("a conversation of over a thousand events read back page by page has each once, in order", () => {
  const all = run(1, 1234);
  const page = (before: number) => {
    const upTo = all.filter((e) => e.seq < BigInt(before));
    return { events: upTo.slice(-eventSegment), more: upTo.length > eventSegment };
  };
  const first = page(9999);
  let held: Segment<Sequenced> = joinTail({ events: [], whole: false }, first.events, first.more);
  while (!held.whole) {
    // One more than asked for, as when what is held moved meanwhile: still once.
    const p = page(Number(held.events[0].seq) + 1);
    held = joinEarlier(held, p.events, p.more);
  }
  assert.deepEqual(seqs(held.events), seqs(all));
});

test("shown from a turn or a message, not from inside a run of tools", () => {
  const part = { events: [ev(5, "toolResult"), ev(6), ev(7, "toolResult"), ev(8, "agentMessage", " \n"), ev(9, "agentMessage"), ev(10)], whole: false };
  assert.deepEqual(seqs(shownOf(part)), [9, 10]);
  assert.deepEqual(seqs(shownOf({ ...part, whole: true })), [5, 6, 7, 8, 9, 10]);
  const tools = { events: run(5, 7), whole: false };
  assert.deepEqual(seqs(shownOf(tools)), [5, 6, 7]); // nothing but tools: as they are
  // Then a message: what showed stays.
  assert.deepEqual(seqs(shownOf({ ...tools, events: [...tools.events, ev(8, "agentMessage")] }, 5n)), [5, 6, 7, 8]);
});

test("reads on back to the start of the last turn, up to a limit", () => {
  assert.equal(readsOn({ events: run(801, 1000), whole: false }), true);
  assert.equal(readsOn({ events: [ev(800, "turnStarted"), ...run(801, 1000)], whole: false }), false);
  assert.equal(readsOn({ events: run(1, 200), whole: true }), false);
  assert.equal(readsOn({ events: run(1001, 1000 + eventSegmentMost), whole: false }), false);
});

test("a kept copy with a gap in it is held from after the gap", () => {
  assert.deepEqual(seqs(unbroken({ events: [...run(1, 3), ...run(7, 9)], whole: true }).events), [7, 8, 9]);
  assert.equal(unbroken({ events: [...run(1, 3), ...run(7, 9)], whole: true }).whole, false);
  assert.equal(unbroken({ events: run(1, 9), whole: true }).whole, true);
});
