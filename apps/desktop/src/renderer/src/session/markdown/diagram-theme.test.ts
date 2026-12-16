import { test } from "node:test";
import assert from "node:assert/strict";
import { diagramColors } from "./diagram-theme.ts";

test("a diagram takes the Fluent tokens, and the token file's values where the page has none (工单 #291 #62)", () => {
  const light = diagramColors(false);
  assert.equal(light.primaryBorderColor, "#0078d4");
  assert.equal(light.primaryTextColor, "#201f1e");
  assert.equal(light.background, "#ffffff");
  const dark = diagramColors(true);
  assert.equal(dark.darkMode, true);
  assert.equal(dark.primaryBorderColor, "#479ef5");
  assert.equal(dark.background, "#262a36");
  assert.equal(dark.edgeLabelBackground, dark.background);
});

test("a token the page holds wins; one mermaid can't read as a colour doesn't", () => {
  const page: Record<string, string> = { "--color-text": " #111111 ", "--surface-solid-white": "rgba(255, 255, 255, 0.5)" };
  const c = diagramColors(false, (t) => page[t] ?? "");
  assert.equal(c.primaryTextColor, "#111111");
  assert.equal(c.background, "#ffffff");
});
