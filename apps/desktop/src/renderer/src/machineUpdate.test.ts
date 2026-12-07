import { test } from "node:test";
import assert from "node:assert/strict";
import { machineUpdateView } from "./machineUpdate.ts";

const m = (selfUpdate?: object, o: { online?: boolean; version?: string } = {}) =>
  ({ online: o.online ?? true, status: { version: o.version ?? "0.2.1", selfUpdate } }) as never;
const asked = (outcome: string, latest = "0.2.2") => ({ version: "0.2.1", latest, outcome, busy: 0 }) as never;

test("why it can't be updated from here: the app's, by hand, or too old to say", () => {
  assert.deepEqual(machineUpdateView(m({ unsupported: "app" })), { kind: "app" });
  assert.deepEqual(machineUpdateView(m({ unsupported: "manual" })), { kind: "manual" });
  assert.deepEqual(machineUpdateView(m(undefined)), { kind: "older" });
  assert.deepEqual(machineUpdateView(m(undefined, { online: false })), { kind: "offline" });
  assert.deepEqual(machineUpdateView(m({}, { online: false })), { kind: "offline" });
});

test("what its status says: waiting for its sessions, a failure, a newer release, nothing known", () => {
  assert.deepEqual(machineUpdateView(m({ waiting: "0.2.2", available: "0.2.2" })), { kind: "waiting", version: "0.2.2" });
  assert.deepEqual(machineUpdateView(m({ error: "could not look for an update: offline" })), { kind: "failed", error: "could not look for an update: offline" });
  assert.deepEqual(machineUpdateView(m({ available: "0.2.2" })), { kind: "available", version: "0.2.2" });
  assert.deepEqual(machineUpdateView(m({})), { kind: "idle" });
});

test("what came of asking: up to date, under way while it restarts, done once it runs the new version", () => {
  assert.deepEqual(machineUpdateView(m({}), asked("current", "0.2.1")), { kind: "current", version: "0.2.1" });
  assert.deepEqual(machineUpdateView(m({}, { online: false }), asked("updating")), { kind: "updating", version: "0.2.2" });
  assert.deepEqual(machineUpdateView(m({}, { version: "0.2.2" }), asked("updating")), { kind: "updated", version: "0.2.2" });
  // Waiting is the status's to say, as it says it on every device.
  assert.deepEqual(machineUpdateView(m({ waiting: "0.2.2" }), asked("waiting")), { kind: "waiting", version: "0.2.2" });
});
