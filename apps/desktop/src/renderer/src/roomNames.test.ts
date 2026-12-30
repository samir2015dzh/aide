import assert from "node:assert/strict";
import { test } from "node:test";
import { atQuery, namedIn } from "./bots/roomNames.ts";

const members = [{ botKey: "a", name: "Claude Code" }, { botKey: "b", name: "Codex" }, { botKey: "b2", name: "Codex 2" }, { botKey: "c", name: "" }];

test("the members the words name, whatever their case; an empty name is no one's", () => {
  assert.deepEqual(namedIn("@codex 看看，再请 @Claude Code 确认", members), ["a", "b"]);
  assert.deepEqual(namedIn("Codex，@别人", members), []);
  assert.deepEqual(namedIn("@", members), []);
});

test("a name that starts another's: the longest that fits is meant", () => {
  assert.deepEqual(namedIn("@Codex 2 来", members), ["b2"]);
  assert.deepEqual(namedIn("@Codex 2 和 @Codex 都来", members), ["b", "b2"]);
});

test("what is typed after the last @, not of an address", () => {
  assert.equal(atQuery("@"), "");
  assert.equal(atQuery("请@Cla"), "Cla");
  assert.equal(atQuery("好 @Claude Co"), "Claude Co");
  assert.equal(atQuery("me@example"), undefined);
  assert.equal(atQuery("没有"), undefined);
});
