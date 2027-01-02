import assert from "node:assert/strict";
import { test } from "node:test";
import type { Step } from "@aide/core";
import { railTurns, turnAt } from "./rail.ts";

const user = (seq: number, text: string, from = "owner") => ({ kind: "user", seq: BigInt(seq), text, at: undefined, from, fromName: "" }) as Step;
const agent = (seq: number, text: string) => ({ kind: "agent", seq: BigInt(seq), text, at: undefined }) as Step;
const end = (seq: number, took?: number, diffStat?: object) => ({ kind: "turnEnd", seq: BigInt(seq), end: { diffStat }, took }) as unknown as Step;
const own = (it: Step) => it.kind === "user" && it.from === "owner";

test("a mark for each of the person's messages, with the last words and what came of it", () => {
  const turns = railTurns(
    [agent(1, "before"), user(2, "fix it"), agent(3, "looking"), agent(4, "fixed"), end(5, 84_000, { filesChanged: 1, insertions: 3, deletions: 1 }), user(6, "from a bot", "bot"), agent(7, "ok"), user(8, "and now?")],
    own,
  );
  assert.deepEqual(turns.map(({ key, text, reply, took, insertions, deletions }) => ({ key, text, reply, took, insertions, deletions })), [
    { key: "2", text: "fix it", reply: "ok", took: 84_000, insertions: 3, deletions: 1 },
    { key: "8", text: "and now?", reply: "", took: undefined, insertions: 0, deletions: 0 },
  ]);
});

test("the longer the turn, the longer its mark, and never past the longest", () => {
  const work = (from: number, n: number) => Array.from({ length: n }, (_, i) => agent(from + i, "x"));
  const sizes = railTurns([user(1, "a"), ...work(2, 2), user(10, "b"), ...work(11, 20), user(100, "c"), ...work(101, 500)], own).map((t) => t.size);
  assert.ok(sizes[0] > 0 && sizes[0] < sizes[1] && sizes[1] < 1);
  assert.equal(sizes[2], 1);
});

test("the turn being read: by the row at the top of the view; at the end, the last", () => {
  assert.equal(turnAt([1, 6, 20], { row: 0, end: false }), 0);
  assert.equal(turnAt([1, 6, 20], { row: 6, end: false }), 1);
  assert.equal(turnAt([1, 6, 20], { row: 19, end: false }), 1);
  assert.equal(turnAt([1, 6, 20], { row: 3, end: true }), 2);
});
