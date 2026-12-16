import { test } from "node:test";
import assert from "node:assert/strict";
import type { TranscriptItem } from "@aide/core";
import { readRows } from "./readOnlyRows.ts";

const at = (h: number) => new Date(2026, 11, 16, h);
const items = [
  { kind: "turn", seq: 1n, turn: 1, at: at(9), asker: "" },
  { kind: "user", seq: 2n, text: "hi" },
  { kind: "agent", seq: 3n, text: "a" },
  { kind: "tool", seq: 4n },
  { kind: "agent", seq: 5n, text: "b" },
  { kind: "turnEnd", seq: 6n },
  { kind: "turn", seq: 7n, turn: 2, at: at(11), asker: "" },
  { kind: "agent", seq: 8n, text: "c" },
  { kind: "tool", seq: 9n },
] as unknown as TranscriptItem[];

test("readRows: a reply ends at its last message; a turn's line knows the turn before (工单 #291 #31)", () => {
  const rows = readRows(items);
  assert.deepEqual(rows.map((r) => r.key), ["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
  assert.deepEqual(rows.filter((r) => r.kind === "agent").map((r) => r.end), [false, true, true]);
  assert.equal(rows[0].previous, undefined);
  assert.equal(rows[6].previous?.getTime(), at(9).getTime());
  assert.deepEqual(rows.map((r) => r.i), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
});

test("readRows: while its turn runs, the last reply has not ended", () => {
  assert.equal(readRows(items, false).find((r) => r.key === "8")!.end, false);
  assert.equal(readRows(items, false).find((r) => r.key === "5")!.end, true);
});
