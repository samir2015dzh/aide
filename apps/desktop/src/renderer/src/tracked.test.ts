import assert from "node:assert/strict";
import { test } from "node:test";
import { keepSame } from "./tracked.ts";

test("a list read again with the same in it is the one held", () => {
  const was = [1, 2];
  assert.equal(keepSame(was, [1, 2]), was);
  assert.deepEqual([keepSame(was, [1, 3]), keepSame(was, [1]), keepSame(was, [])], [[1, 3], [1], []]);
  const odd = (a: number, b: number) => a % 2 === b % 2;
  assert.equal(keepSame(was, [3, 4], odd), was);
});
