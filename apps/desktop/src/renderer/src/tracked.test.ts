import assert from "node:assert/strict";
import { test } from "node:test";
import { keepSame, tracked } from "./tracked.ts";

test("a reader hears only of the fields it read, and reads what is there now", () => {
  let store = { a: 1, b: 1, c: 1 };
  const read = tracked(() => store);
  const first = read();
  assert.equal(first.a, 1);
  store = { ...store, b: 2 };
  assert.equal(read(), first); // b was not read: nothing to draw again
  assert.equal(first.b, 2); // read now, in a handler: as it is, not as it was
  store = { ...store, a: 5, b: 3 };
  assert.equal(first.a, 1); // a render keeps what it was given until it is drawn again
  const second = read();
  assert.notEqual(second, first);
  assert.deepEqual([second.a, second.b, first.a], [5, 3, 1]);
  store = { ...store, c: 9 };
  assert.equal(read(), second);
});

test("a list read again with the same in it is the one held", () => {
  const was = [1, 2];
  assert.equal(keepSame(was, [1, 2]), was);
  assert.deepEqual([keepSame(was, [1, 3]), keepSame(was, [1]), keepSame(was, [])], [[1, 3], [1], []]);
  const odd = (a: number, b: number) => a % 2 === b % 2;
  assert.equal(keepSame(was, [3, 4], odd), was);
});
