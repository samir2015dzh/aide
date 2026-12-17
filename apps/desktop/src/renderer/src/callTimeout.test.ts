import assert from "node:assert/strict";
import { test } from "node:test";
import { callTimeoutMs, unaryTimeout } from "./callTimeout.ts";

test("#297 #37 an ordinary call has a limit; long work and calls carrying files have none", () => {
  assert.equal(unaryTimeout("SendMessage", { sessionId: "s", text: "hi" }), callTimeoutMs);
  assert.equal(unaryTimeout("PostRoomMessage", { roomId: "r", text: "hi" }), callTimeoutMs);
  assert.equal(unaryTimeout("ListSessions", {}), callTimeoutMs);
  // Work that may rightly take minutes.
  for (const m of ["UpdateMachineAgent", "InstallMachineACPRegistryAgent", "StartMachineAgentLogin", "PushSession", "GetDiff", "ReadAttachment", "RunMiniAssistant"])
    assert.equal(unaryTimeout(m, {}), undefined, m);
  // Files on their way to another machine: sent at the link's pace.
  assert.equal(unaryTimeout("SendMessage", { sessionId: "s", attachments: [{ name: "a.png", data: new Uint8Array([1]) }] }), undefined);
  assert.equal(unaryTimeout("StartSession", { machineId: "m", session: { prompt: "p", attachments: [{ data: new Uint8Array(3) }] } }), undefined);
  // An empty list of files is none.
  assert.equal(unaryTimeout("StartSession", { machineId: "m", session: { prompt: "p", attachments: [] } }), callTimeoutMs);
});
