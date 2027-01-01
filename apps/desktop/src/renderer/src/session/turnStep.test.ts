import assert from "node:assert/strict";
import { test } from "node:test";
import { stepTarget } from "./turnStep.ts";

const mine = [1, 6, 20];
const at = (row: number, past = false, end = false) => ({ row, past, end });

test("up: the start of what is being read, then the message before; from the end, the last one", () => {
  assert.equal(stepTarget(mine, at(25, false, true), -1), 20);
  assert.equal(stepTarget(mine, at(20), -1), 6);
  assert.equal(stepTarget(mine, at(20, true), -1), 20);
  assert.equal(stepTarget(mine, at(12), -1), 6);
  assert.equal(stepTarget(mine, at(1), -1), undefined); // earlier ones may not be read yet
  assert.equal(stepTarget([], at(3, false, true), -1), undefined);
});

test("down: the next message, and past the last one the end", () => {
  assert.equal(stepTarget(mine, at(1), 1), 6);
  assert.equal(stepTarget(mine, at(6, true), 1), 20);
  assert.equal(stepTarget(mine, at(20), 1), "end");
  assert.equal(stepTarget(mine, at(25, false, true), 1), undefined);
});
