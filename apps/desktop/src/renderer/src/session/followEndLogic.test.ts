import { test } from "node:test";
import assert from "node:assert/strict";
import { glideStart, isMessage, sentAnew, unreadAfter, unreadBadge, type FollowRow } from "./followEndLogic.ts";

const row = (key: string, kind = "agent"): FollowRow => ({ key, kind });
const seenOf = (rows: FollowRow[]) => new Set(rows.map((r) => r.key));

test("unreadAfter: messages after the last row seen count, once each", () => {
  const seen = [row("1", "user"), row("2"), row("3", "tools")];
  assert.equal(unreadAfter(seen, seenOf(seen)), 0);
  const later = [...seen, row("4"), row("5", "tools"), row("6", "user"), row("7", "turnEnd"), row("8", "question")];
  assert.equal(unreadAfter(later, seenOf(seen)), 3);
});

test("unreadAfter: a message written as it comes keeps its key and counts once however long it grows", () => {
  const seen = [row("1", "user"), row("2")];
  // The draft of the next reply comes in, then is stored under the same key, then the next starts.
  assert.equal(unreadAfter([...seen, row("3")], seenOf(seen)), 1);
  assert.equal(unreadAfter([...seen, row("3")], seenOf(seen)), 1);
  assert.equal(unreadAfter([...seen, row("3"), row("4")], seenOf(seen)), 2);
});

test("unreadAfter: earlier history coming in above does not count", () => {
  const seen = [row("10", "user"), row("11")];
  const rows = [row("1", "user"), row("2"), row("3"), ...seen];
  assert.equal(unreadAfter(rows, seenOf(seen)), 0);
  assert.equal(unreadAfter([...rows, row("12")], seenOf(seen)), 1);
});

test("unreadAfter: a row seen that went (merged into another) leaves the count to the last one still there", () => {
  const seen = [row("1", "user"), row("2"), row("3", "tools")];
  // "3" became part of a later work row; what follows "2" is new.
  assert.equal(unreadAfter([row("1", "user"), row("2"), row("4", "tools"), row("5")], seenOf(seen)), 1);
});

test("unreadAfter: nothing seen is left (another conversation) counts nothing", () => {
  assert.equal(unreadAfter([row("a"), row("b")], seenOf([row("x")])), 0);
  assert.equal(unreadAfter([], new Set()), 0);
});

test("unreadAfter: what counts can be chosen (a room's messages from others)", () => {
  const seen = [row("m1", "msg")];
  const rows = [...seen, row("m2", "mine"), row("m3", "msg"), row("s1", "sys")];
  assert.equal(unreadAfter(rows, seenOf(seen), (r) => r.kind === "msg"), 1);
});

test("isMessage: things said, not steps or notes", () => {
  for (const k of ["user", "agent", "message", "question"]) assert.equal(isMessage(row("1", k)), true, k);
  for (const k of ["tools", "tool", "turn", "turnEnd", "error", "rollback", "rescued", "cacheWarmup"]) assert.equal(isMessage(row("1", k)), false, k);
});

test("unreadBadge: up to 99, then 99+", () => {
  assert.equal(unreadBadge(0), "0");
  assert.equal(unreadBadge(7), "7");
  assert.equal(unreadBadge(99), "99");
  assert.equal(unreadBadge(100), "99+");
  assert.equal(unreadBadge(-1), "0");
});

test("glideStart: near, from where it is; far, from two screens above the end", () => {
  // view 500, end at 9500.
  assert.equal(glideStart(9000, 10_000, 500), 9000);
  assert.equal(glideStart(8000, 10_000, 500), 8000);
  assert.equal(glideStart(0, 10_000, 500), 8500);
  // Content shorter than the view.
  assert.equal(glideStart(0, 300, 500), 0);
});

test("sentAnew: a message queued since, not what was there when the page opened", () => {
  assert.equal(sentAnew(null, ["a"]), false);
  assert.equal(sentAnew(new Set(["a"]), ["a"]), false);
  assert.equal(sentAnew(new Set(["a"]), []), false);
  assert.equal(sentAnew(new Set(["a"]), ["a", "b"]), true);
  assert.equal(sentAnew(new Set(), ["b"]), true);
});
