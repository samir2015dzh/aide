import { test } from "node:test";
import assert from "node:assert/strict";
import { Code, ConnectError } from "@connectrpc/connect";
import { UserError, errorKind, looksInternal } from "./errorWords.ts";

// 工单 #223: no internal exception's own text is ever said to the owner — only what was worded for people.
test("what was worded for people is said; the app's own slips and the transport's words are not", () => {
  assert.deepEqual(errorKind(new UserError("这台电脑上的 Aide 需要更新")), { kind: "said", text: "这台电脑上的 Aide 需要更新" });
  assert.deepEqual(errorKind("没有这个项目"), { kind: "said", text: "没有这个项目" });
  assert.deepEqual(errorKind(new ConnectError("session s_1 has a turn in progress (running)", Code.FailedPrecondition)), { kind: "said", text: "session s_1 has a turn in progress (running)" });
  assert.deepEqual(errorKind(new ConnectError("Failed to fetch", Code.Unknown)), { kind: "unreachable" });
  assert.deepEqual(errorKind(new ConnectError("connect ECONNREFUSED", Code.Unavailable)), { kind: "unreachable" });
  assert.deepEqual(errorKind(new ConnectError("This operation was aborted", Code.Canceled)), { kind: "unexpected" });
  // The page gave up waiting for an answer (工单 #297 #37): said as out of reach, not in the transport's words.
  assert.deepEqual(errorKind(new ConnectError("the operation timed out", Code.DeadlineExceeded)), { kind: "unreachable" });
  assert.deepEqual(errorKind(new TypeError("Cannot read properties of undefined (reading 'agents')")), { kind: "unexpected" });
  assert.deepEqual(errorKind(new Error("rememberCoroutineScope left the composition")), { kind: "unexpected" });
  assert.deepEqual(errorKind(undefined), { kind: "unexpected" });
});

// 工单 #235: aided's words that are not for people — an internal id, the system's or a transport's error, a chain of
// wrapped errors — are not said either; its plain sentences still are.
test("aided's internal text is not said", () => {
  assert.equal(looksInternal("c_wmexon2lzsr2bmydpo3n4uka has no inbox yet"), true);
  assert.equal(looksInternal("session s_1a2b3c4d_01j9xyz1234567890abcdef failed"), true);
  assert.equal(looksInternal("sending: dial tcp 10.0.0.1:443: i/o timeout"), true);
  assert.equal(looksInternal("a: b: c: d"), true);
  assert.equal(looksInternal("session s_1 has a turn in progress (running)"), false);
  assert.deepEqual(errorKind(new ConnectError("c_wmexon2lzsr2bmydpo3n4uka has no inbox yet", Code.FailedPrecondition)), { kind: "unexpected" });
});
