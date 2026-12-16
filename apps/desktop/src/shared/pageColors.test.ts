import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { pageBackground } from "./pageColors.ts";

test("a window's colour is its page's background, light and dark (工单 #291 #59)", () => {
  const css = fs.readFileSync(new URL("../renderer/src/styles/fluent-tokens.css", import.meta.url), "utf8");
  const pages = [...css.matchAll(/--surface-page:\s*(#[0-9a-f]{6})/gi)].map((m) => m[1].toLowerCase());
  // Light first (:root), then dark (the system's, and the one chosen in settings).
  assert.equal(pages[0], pageBackground.light);
  assert.ok(pages.length >= 2 && pages.slice(1).every((c) => c === pageBackground.dark), pages.join(" "));
});
