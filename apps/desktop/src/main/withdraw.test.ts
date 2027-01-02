import assert from "node:assert/strict";
import { test } from "node:test";
import { noticeOf, stale } from "./withdraw.ts";

test("a session's notifications go once seen, answered or read; others stay (工单 #291 #42)", () => {
  assert.deepEqual(noticeOf("session-question-ab-12"), { kind: "question", sessionId: "ab-12" });
  assert.deepEqual(noticeOf("quiet-x"), { kind: "quiet", sessionId: "x" });
  assert.equal(noticeOf("room-r1"), undefined);
  const sessions = new Map([
    ["a", { question: true, unread: true, due: true }],
    ["b", { question: false, unread: false, due: false }],
  ]);
  assert.equal(stale("session-question-a", sessions, ""), false, "still waiting");
  assert.equal(stale("session-question-b", sessions, ""), true, "answered");
  assert.equal(stale("answer-a", sessions, ""), false, "the question it could not answer still waits");
  assert.equal(stale("answer-b", sessions, ""), true, "answered after all");
  assert.equal(stale("session-turnDone-a", sessions, ""), false, "not read");
  assert.equal(stale("session-turnDone-b", sessions, ""), true, "read");
  assert.equal(stale("session-later-a", sessions, ""), false, "not looked at");
  assert.equal(stale("session-later-b", sessions, ""), true, "opened, or put off again");
  assert.equal(stale("session-failed-b", sessions, ""), false, "a failure stays until looked at");
  assert.equal(stale("session-failed-a", sessions, "a"), true, "its page in front");
  assert.equal(stale("quiet-a", sessions, "a"), true);
  assert.equal(stale("session-question-z", sessions, ""), false, "not in the list now");
  assert.equal(stale("room-a", sessions, "a"), false, "rooms have their own");
});
