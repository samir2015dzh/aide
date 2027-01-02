import assert from "node:assert/strict";
import { test } from "node:test";
import { findHits, folded, hitAt, maySay, places, startAt, stepHit } from "./findLogic.ts";
import { shownWords } from "./markdown/plain.ts";

const rows = [["Alpha beta", "no"], ["gamma ALPHA, alpha"], [], ["don’t alpha"]].map((texts, i) => ({ key: String(i * 10), texts }));
const find = (q: string, of = rows) => findHits(of, folded(q.trim()), (i) => of[i].texts.map(folded));

test("places ignore case and the way quotes are written, and never overlap", () => {
  assert.deepEqual(places(folded("aAaa"), "aa"), [0, 2]);
  assert.deepEqual(places(folded("Don’t “stop”"), folded("don't \"STOP\"")), [0]);
  assert.deepEqual(places("查找，再查找", "查找"), [0, 4]);
  assert.deepEqual(places("anything", ""), []);
  assert.equal(folded("İstanbul").length, "İstanbul".length);
});

test("only a text surely without the words is passed over", () => {
  assert.ok(maySay("a [link](x) **wo**rd", "word"));
  assert.ok(maySay("a [link](x) word", "link word"));
  assert.ok(maySay("a &amp; b", "&"));
  assert.ok(!maySay("a [link](x) word", "sword"));
});

test("every row's places in order, each by its row and its turn in it", () => {
  assert.deepEqual(find(" alpha "), [
    { key: "0", row: 0, nth: 0 },
    { key: "10", row: 1, nth: 0 },
    { key: "10", row: 1, nth: 1 },
    { key: "30", row: 3, nth: 0 },
  ]);
  assert.deepEqual(find("  "), []);
  assert.deepEqual(find("betano"), []); // never across two blocks
});

test("new words start at the top of the view, at the end at the latest; what is at stays as rows come in above", () => {
  const hits = find("alpha");
  assert.equal(startAt(hits, { row: 1, end: false }), 1);
  assert.equal(startAt(hits, { row: 9, end: false }), 3);
  assert.equal(startAt(hits, { row: 1, end: true }), 3);
  assert.equal(startAt([], { row: 1, end: true }), -1);
  const earlier = find("alpha", [{ key: "-10", texts: ["alpha alpha"] }, ...rows]);
  assert.equal(hitAt(earlier, hits[2]), 4);
  assert.equal(hitAt(earlier, undefined), -1);
  assert.deepEqual([stepHit(3, 1, 4), stepHit(0, -1, 4), stepHit(-1, 1, 4), stepHit(-1, -1, 4), stepHit(-1, 1, 0)], [0, 3, 0, 3, -1]);
});

test("a reply is searched as it reads, not as it is written", () => {
  assert.deepEqual(shownWords("# Plan **now**\n\nsee [the `file`](x.ts) at 19:56\n\n- one\n- two\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\n```ts\nconst a = 1;\n```"), [
    "Plan now", "see the file at 19:56", "one", "two", "a", "b", "1", "2", "const a = 1;",
  ]);
  assert.deepEqual(shownWords("$$\nx^2\n$$\n\n```mermaid\ngraph TD\n```"), []);
});
