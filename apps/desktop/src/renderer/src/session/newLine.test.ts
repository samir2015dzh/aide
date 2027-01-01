import assert from "node:assert/strict";
import { test } from "node:test";
import { lineOver, newFrom, noteRead, readTo, type LineRow } from "./newLine.ts";

const turn = (seq: number, turn: number) => ({ seq: BigInt(seq), kind: { case: "turnStarted", value: { turn } } });
const say = (seq: number) => ({ seq: BigInt(seq), kind: { case: "agentMessage" } });
// Three turns, at 1, 4 and 7.
const events = [turn(1, 1), say(2), say(3), turn(4, 2), say(5), say(6), turn(7, 3), say(8), say(9)];
const was = (turns: number, o: { to?: bigint; turnCount?: number; last?: bigint } = {}) => ({ turns, turnCount: 3, last: 9n, ...o });

test("new starts at the turn after the last one seen, or after what the page showed, whichever is later", () => {
  assert.equal(newFrom(events, false, was(1)), 4n);
  assert.equal(newFrom(events, false, was(1, { to: 5n })), 6n);
  assert.equal(newFrom(events, false, was(2, { to: 3n })), 7n); // the second was seen on the phone
  assert.equal(newFrom(events, false, was(0, { to: 2n })), 3n); // left in the middle of its first turn
});

test("nothing is new, or nothing says so", () => {
  assert.equal(newFrom(events, false, was(0)), undefined); // never opened
  assert.equal(newFrom(events, false, was(3)), undefined);
  assert.equal(newFrom(events, false, was(3, { to: 8n })), undefined); // seen elsewhere since
  assert.equal(newFrom(events, false, was(1, { to: 9n })), undefined);
  assert.equal(newFrom(events, false, was(2, { last: 6n })), undefined); // that turn came while the page is open
});

test("where it starts may not be read yet", () => {
  assert.equal(newFrom(events.slice(4), true, was(1)), "earlier");
  assert.equal(newFrom(events.slice(4), true, was(1, { to: 4n })), 5n);
  assert.equal(newFrom(events.slice(3), true, was(1)), "earlier"); // nor is the turn before it
  assert.equal(newFrom(events.slice(3), false, was(0, { to: 1n })), 2n);
});

test("the line is over the first new row that is not one's own message", () => {
  const row = (seq: number, kind: string, own = false): LineRow => ({ key: String(seq), seq: BigInt(seq), kind, own });
  const rows = [row(1, "turn"), row(2, "user", true), row(3, "agent"), row(4, "turn"), row(5, "user", true), row(6, "agent"), row(7, "turn"), row(8, "agent")];
  assert.equal(lineOver(rows, 4n, 9n), "6");
  assert.equal(lineOver(rows, 7n, 9n), "7"); // a turn of its own accord, with its time
  assert.equal(lineOver(rows, 8n, 9n), "8");
  assert.equal(lineOver(rows, 4n, 5n), undefined); // only one's own message
});

test("what the page showed only grows", () => {
  noteRead("s", 5n);
  noteRead("s", 3n);
  assert.equal(readTo("s"), 5n);
  assert.equal(readTo("other"), undefined);
});
