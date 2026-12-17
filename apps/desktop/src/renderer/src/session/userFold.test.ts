import { test } from "node:test";
import assert from "node:assert/strict";
import { drawnLines, folds, USER_FOLD_LINES } from "./userFold.ts";

test("drawnLines: the box's height less its padding, in lines (工单 #292 条目 3)", () => {
  // 14px text at line height 1.55 (21.7px), 8px padding above and below.
  assert.equal(drawnLines(16 + 21.7 * 6, 16, 21.7), 6);
  assert.equal(drawnLines(16 + 21.7 * 7, 16, 21.7), 7);
  // Rounding of the browser's heights does not make a line.
  assert.equal(drawnLines(16 + 21.7 * 6 + 0.4, 16, 21.7), 6);
  assert.equal(drawnLines(100, 16, 0), 0);
});

test("folds: past six lines, not at six", () => {
  assert.equal(USER_FOLD_LINES, 6);
  assert.equal(folds(6), false);
  assert.equal(folds(7), true);
  assert.equal(folds(1), false);
});
