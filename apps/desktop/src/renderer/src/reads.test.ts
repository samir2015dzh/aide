import assert from "node:assert/strict";
import { test } from "node:test";
import { newestRead } from "./reads.ts";

test("#297 #34 reads that overlap: an older one coming back after a newer one does not land", () => {
  const r = newestRead();
  assert.equal(r.busy(), false);
  const first = r.begin();
  const second = r.begin();
  assert.equal(r.busy(), true);
  // The newer comes back first and lands; the older, back later, is dropped.
  assert.equal(second(), true);
  assert.equal(r.busy(), true);
  assert.equal(first(), false);
  assert.equal(r.busy(), false);
  // In order, each lands.
  const third = r.begin();
  assert.equal(third(), true);
  const fourth = r.begin();
  assert.equal(fourth(), true);
  // Asked twice of one read (its answer and a later check), it is counted back once.
  assert.equal(fourth(), true);
  assert.equal(r.busy(), false);
});
