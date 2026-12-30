import assert from "node:assert/strict";
import { test } from "node:test";
import { SendKey } from "./sendKey.ts";

test("a send keeps its id until it was taken or is another", () => {
  const k = new SendKey();
  const first = k.of("hello", ["f1"]);
  assert.equal(k.of("hello", ["f1"]), first); // tried again
  const edited = k.of("hello there", ["f1"]);
  assert.notEqual(edited, first);
  assert.notEqual(k.of("hello there", []), edited); // a file less
  const last = k.of("hello there", []);
  k.taken();
  assert.notEqual(k.of("hello there", []), last);
});
