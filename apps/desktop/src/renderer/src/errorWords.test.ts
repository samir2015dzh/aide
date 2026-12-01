import { test } from "node:test";
import assert from "node:assert/strict";
import { Code, ConnectError } from "@connectrpc/connect";
import { UserError, errorKind } from "./errorWords.ts";

// 工单 #223: no internal exception's own text is ever said to the owner — only what was worded for people.
test("what was worded for people is said; the app's own slips and the transport's words are not", () => {
  assert.deepEqual(errorKind(new UserError("这台电脑上的 Aide 需要更新")), { kind: "said", text: "这台电脑上的 Aide 需要更新" });
  assert.deepEqual(errorKind("没有这个项目"), { kind: "said", text: "没有这个项目" });
  assert.deepEqual(errorKind(new ConnectError("session s_1 has a turn in progress (running)", Code.FailedPrecondition)), { kind: "said", text: "session s_1 has a turn in progress (running)" });
  assert.deepEqual(errorKind(new ConnectError("Failed to fetch", Code.Unknown)), { kind: "unreachable" });
  assert.deepEqual(errorKind(new ConnectError("connect ECONNREFUSED", Code.Unavailable)), { kind: "unreachable" });
  assert.deepEqual(errorKind(new ConnectError("This operation was aborted", Code.Canceled)), { kind: "unexpected" });
  assert.deepEqual(errorKind(new TypeError("Cannot read properties of undefined (reading 'agents')")), { kind: "unexpected" });
  assert.deepEqual(errorKind(new Error("rememberCoroutineScope left the composition")), { kind: "unexpected" });
  assert.deepEqual(errorKind(undefined), { kind: "unexpected" });
});
