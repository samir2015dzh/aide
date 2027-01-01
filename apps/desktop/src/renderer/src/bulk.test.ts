import { test } from "node:test";
import assert from "node:assert/strict";
import { eachOf, finished, finishedOf, readable, someNames, stillUnread } from "./bulk.ts";

// session.proto's values (no TypeScript enums under node --test).
const QUEUED = 1,
  RUNNING = 3,
  IDLE = 4,
  CRASHED = 8,
  WAITING = 9;
const INTERRUPTED = 17,
  AGENT_CRASHED = 5;

const session = (id: string, over: Record<string, unknown> = {}) =>
  ({ sessionId: id, status: IDLE, progress: { turnCount: 1 }, seen: { turns: 0 }, ...over }) as never;

const all = [
  session("unseen"),
  session("seen", { seen: { turns: 1 } }),
  session("stopped", { progress: { turnCount: 2, lastFailure: { kind: INTERRUPTED } } }),
  session("failed", { progress: { turnCount: 1, lastFailure: { kind: AGENT_CRASHED } } }),
  session("crashed", { status: CRASHED }),
  session("running", { status: RUNNING }),
  session("queued", { status: QUEUED }),
  session("asks", { status: WAITING, progress: { turnCount: 1, pendingQuestion: { questionId: "q" } } }),
  session("old machine", { seen: undefined }),
  session("put off", { later: { due: false } }),
  session("due", { later: { due: true } }),
];
const ids = (pick: (s: never) => boolean) => all.filter(pick).map((s) => (s as { sessionId: string }).sessionId);

test("全部标为已读 takes what finished well and is not read yet, nothing at work, asking or failed", () => {
  assert.deepEqual(ids(readable), ["unseen"]);
});

test("归档全部已完成 takes what finished, read or not, or was stopped on purpose; never at work, asking, failed, crashed or listed as 未完成", () => {
  assert.deepEqual(ids((s) => finished(s, new Set())), ["unseen", "seen", "stopped", "old machine"]);
  assert.deepEqual(ids((s) => finished(s, new Set(["stopped"]))), ["unseen", "seen", "old machine"]);
});

test("归档该项目全部已完成 takes what 归档全部已完成 would, of that project alone (工单 #292 条目 5)", () => {
  const two = [
    ...all.map((s) => ({ ...(s as object), projectId: "web" }) as never),
    session("api done", { projectId: "api" }),
    session("api asks", { projectId: "api", status: WAITING, progress: { turnCount: 1, pendingQuestion: { questionId: "q" } } }),
  ];
  const of = (p: string) => finishedOf(two, p, new Set()).map((s) => s.sessionId);
  assert.deepEqual(of("web"), ["unseen", "seen", "stopped", "old machine"]);
  assert.deepEqual(of("api"), ["api done"]);
  assert.deepEqual(of("none"), []);
});

test("stillUnread: an older machine that takes no read leaves it unread", () => {
  assert.equal(stillUnread(session("x")), true);
  assert.equal(stillUnread(session("x", { seen: { turns: 1 } })), false);
  assert.equal(stillUnread(undefined), false);
});

test("eachOf runs every item a few at a time and counts the failures", async () => {
  let running = 0,
    most = 0;
  const got = await eachOf([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], async (n) => {
    running++;
    most = Math.max(most, running);
    await new Promise((r) => setTimeout(r, 5));
    running--;
    if (n % 4 === 0) throw new Error(`no ${n}`);
  }, 3);
  assert.equal(got.ok.length, 8);
  assert.equal(got.failed, 2);
  assert.equal((got.why as Error).message, "no 4");
  assert.ok(most <= 3);
});

test("eachOf says which failed and how far it is; the line names the first few (工单 #291 #38)", async () => {
  const seen: number[] = [];
  const got = await eachOf([1, 2, 3, 4, 5], async (n) => { if (n % 2 === 0) throw new Error(`no ${n}`); }, 2, (n) => seen.push(n));
  assert.deepEqual([...got.bad].sort(), [2, 4]);
  assert.deepEqual(seen, [1, 2, 3, 4, 5]);
  assert.deepEqual(someNames(["甲", "乙"]), { first: ["甲", "乙"], more: 0 });
  assert.deepEqual(someNames(["a", "b", "c", "d", "e"]), { first: ["a", "b", "c"], more: 2 });
});
