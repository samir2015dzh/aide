import assert from "node:assert/strict";
import { test } from "node:test";
import type { Question } from "@aide/proto/session";
import { noticeAnswers } from "./noticeAnswers.ts";

const item = (options: number, o: { multiSelect?: boolean; secret?: boolean; allowOther?: boolean } = {}) => ({ id: "i1", text: "Which?", options: Array.from({ length: options }, (_, i) => ({ label: `o${i + 1}` })), ...o });
const ask = (...items: ReturnType<typeof item>[]) => noticeAnswers({ items } as unknown as Question);

test("a single choice is answered from its notification, in one's own words where it takes them", () => {
  assert.deepEqual(ask(item(2, { allowOther: false })), { itemId: "i1", options: ["o1", "o2"], reply: false });
  assert.deepEqual(ask(item(4, { allowOther: true })), { itemId: "i1", options: ["o1", "o2", "o3", "o4"], reply: true });
});

test("options there is no room for are all left out", () => {
  assert.deepEqual(ask(item(5, { allowOther: true })), { itemId: "i1", options: [], reply: true });
  assert.equal(ask(item(6, { allowOther: false })), undefined);
});

test("any other question is answered on its page", () => {
  assert.equal(ask(item(2, { multiSelect: true })), undefined);
  assert.equal(ask(item(2, { secret: true })), undefined);
  assert.equal(ask(item(0, { allowOther: true })), undefined);
  assert.equal(ask(item(2), item(2)), undefined);
});
