import { test } from "node:test";
import assert from "node:assert/strict";
import { instanceFrom, rcLink } from "./agyRemote.ts";

// 工单 #186: the instance is read from what Remote Control's address bar shows for a machine, or pasted alone.
test("the instance from a pasted address", () => {
  assert.equal(instanceFrom("https://antigravity.google.com/r/abc-123_X"), "abc-123_X");
  assert.equal(instanceFrom("  https://antigravity.google.com/r/abc-123?p=c%2Fxyz  "), "abc-123");
  assert.equal(instanceFrom("https://antigravity.google.com/r/abc-123/"), "abc-123");
  assert.equal(instanceFrom("abc-123"), "abc-123");
  for (const bad of ["", "https://antigravity.google.com", "https://evil.example/r/abc-123", "http://antigravity.google.com/r/abc-123", "javascript:alert(1)", "a b c d", "https://antigravity.google.com/r/a%2Fb"])
    assert.equal(instanceFrom(bad), undefined, bad);
});

test("a link straight into a conversation", () => {
  assert.equal(rcLink("abc-123", "6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b"), "https://antigravity.google.com/r/abc-123?p=c%2F6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b");
});
