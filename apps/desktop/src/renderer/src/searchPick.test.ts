import { test } from "node:test";
import assert from "node:assert/strict";
import { pickNamed } from "./searchPick.ts";

const bots = [{ name: "DSH · work-pc" }, { name: "Claude" }, { name: "前端助手" }];
const words = (b: { name: string }) => [b.name];

test("pickNamed: nothing typed finds nothing (the palette lists sessions then)", () => {
  assert.deepEqual(pickNamed(bots, "  ", words), []);
});

test("pickNamed: every word typed, in any case, in its words", () => {
  assert.deepEqual(pickNamed(bots, "dsh", words), [bots[0]]);
  assert.deepEqual(pickNamed(bots, "WORK dsh", words), [bots[0]]);
  assert.deepEqual(pickNamed(bots, "dsh claude", words), []);
  assert.deepEqual(pickNamed(bots, "助手", words), [bots[2]]);
});

test("pickNamed: at most max, in their own order", () => {
  assert.deepEqual(pickNamed(bots, "c", words, 1), [bots[0]]);
});
