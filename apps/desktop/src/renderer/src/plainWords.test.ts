import { test } from "node:test";
import assert from "node:assert/strict";
import { cacheUnavailable, catalogScope, catalogSource, dropCause, usageWindow, warmupWindow } from "./plainWords.ts";

test("the machine's codes become keys of words, and an unknown one the generic word, never itself (工单 #291 #65)", () => {
  assert.equal(dropCause("ttl_idle_expiry"), "ttl_idle_expiry");
  assert.equal(dropCause("something_new"), "other");
  assert.equal(cacheUnavailable("no token usage or request timestamp recorded yet"), "notYet");
  assert.equal(cacheUnavailable("request timestamp unavailable in archive"), "noTime");
  assert.equal(cacheUnavailable("boom"), "other");
  assert.deepEqual(usageWindow("five_hour"), { key: "fiveHour" });
  assert.deepEqual(usageWindow("window_90m"), { key: "minutes", count: 90 });
  assert.deepEqual(usageWindow("seven_day_opus"), { key: "weekOf", model: "Opus" });
  assert.deepEqual(usageWindow("seven_day_oauth_apps"), { key: "other" });
  assert.deepEqual(warmupWindow("Gemini Models · seven_day"), { group: "Gemini Models", key: "seven_day" });
  assert.deepEqual(warmupWindow("five_hour"), { group: "", key: "five_hour" });
  assert.equal(catalogSource("acp_update"), "acp_update");
  assert.equal(catalogSource(""), "none");
  assert.equal(catalogSource("x"), "other");
  assert.deepEqual(catalogScope("isolated"), { kind: "isolated" });
  assert.deepEqual(catalogScope("workspace:ab12"), { kind: "workspace" });
  assert.deepEqual(catalogScope("demo/s-1"), { kind: "session", projectId: "demo", sessionId: "s-1" });
  assert.deepEqual(catalogScope("odd"), { kind: "other" });
});
