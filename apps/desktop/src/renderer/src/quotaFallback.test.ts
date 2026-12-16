import { test } from "node:test";
import assert from "node:assert/strict";
import { joinFallback, splitFallback, toggleFallback } from "./quotaFallback.ts";

test("fallback engines are picked in order, typed ones after, each once and never the agent itself (工单 #291 #67)", () => {
  assert.deepEqual(toggleFallback(["codex"], "gemini"), ["codex", "gemini"]);
  assert.deepEqual(toggleFallback(["codex", "gemini"], "codex"), ["gemini"]);
  assert.deepEqual(splitFallback(["gemini", "mine", "codex"], new Set(["codex", "gemini"])), { picked: ["gemini", "codex"], other: "mine" });
  assert.deepEqual(joinFallback(["gemini"], " mine, claude ,gemini,, ", "claude"), ["gemini", "mine"]);
});
