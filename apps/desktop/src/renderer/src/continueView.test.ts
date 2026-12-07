import { test } from "node:test";
import assert from "node:assert/strict";
import { cancellable, stageLine, stepped, whyNot, type Move } from "./continueView.ts";

const move = (o: Partial<Move> = {}): Move => ({ sessionId: "s_1", machineId: "m_vps", machineName: "vps-1", stage: "preparing", sent: 0n, total: 0n, ...o });

test("its stages as the owner's device says them, the bytes sent as a share of the snapshot", () => {
  assert.deepEqual(stageLine(move({ stage: "waiting" })), { key: "continueOn.stage.waiting", args: { machine: "vps-1" } });
  assert.deepEqual(stageLine(move({ stage: "sending" })), { key: "continueOn.stage.sending", args: { machine: "vps-1" } });
  assert.deepEqual(stageLine(move({ stage: "sending", sent: 3n << 20n, total: 12n << 20n })), {
    key: "continueOn.stage.sendingPercent",
    args: { machine: "vps-1", percent: 25, size: "12 MB" },
  });
  assert.deepEqual(stageLine(move({ stage: "restoring" })).key, "continueOn.stage.restoring");
  assert.deepEqual(stageLine(move({ stage: "something-new" })).key, "continueOn.stage.preparing");
  assert.deepEqual(stageLine(move({ stage: "sending", error: "the relay went away" })), { key: "continueOn.failed", args: { machine: "vps-1" } });
});

test("what it heard next: bytes while sending, the new session once made", () => {
  let m = stepped(move(), { stage: "sending", sent: 0n, total: 4096n, session: undefined });
  m = stepped(m, { stage: "sending", sent: 2048n, total: 4096n, session: undefined });
  assert.equal(m.sent, 2048n);
  assert.equal(m.total, 4096n);
  m = stepped(m, { stage: "finishing", sent: 0n, total: 0n, session: { sessionId: "s_vps_2" } as never });
  assert.equal(m.sent, 2048n);
  assert.equal(m.total, 4096n);
  assert.equal(m.newSessionId, "s_vps_2");
  m = stepped(m, { stage: "done", sent: 0n, total: 0n, session: undefined });
  assert.equal(m.newSessionId, "s_vps_2");
});

test("called off only before the other machine makes its session", () => {
  assert.equal(cancellable(move({ stage: "waiting" })), true);
  assert.equal(cancellable(move({ stage: "sending" })), true);
  assert.equal(cancellable(move({ stage: "restoring" })), false);
  assert.equal(cancellable(move({ stage: "finishing" })), false);
  assert.equal(cancellable(move({ stage: "sending", error: "x" })), false);
});

test("why a machine can't take it: offline, out of reach, a reason worded for people, else as aided said it", () => {
  const has = (k: string) => k === "errors.continue_no_project";
  const t = (o: object) => ({ available: false, reason: "raw words", code: "", machineName: "vps-1", ...o });
  assert.equal(whyNot(t({ available: true }), has), null);
  assert.deepEqual(whyNot(t({ code: "offline" }), has), { key: "continueOn.offline", args: { machine: "vps-1" } });
  assert.deepEqual(whyNot(t({ code: "unreachable" }), has), { key: "continueOn.unreachable", args: { machine: "vps-1" } });
  assert.deepEqual(whyNot(t({ code: "continue_no_project" }), has), { key: "errors.continue_no_project" });
  assert.deepEqual(whyNot(t({ code: "continue_something_new" }), has), { text: "raw words" });
});
