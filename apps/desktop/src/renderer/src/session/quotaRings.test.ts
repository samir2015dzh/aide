import assert from "node:assert/strict";
import { test } from "node:test";
import type { UsageWindow } from "@aide/proto/machine";
import { quotaRings, quotaTone, remainingPct } from "./quotaRings.ts";

const w = (key: string, utilization: number, more: Partial<UsageWindow> = {}) =>
  ({ key, utilization, label: "", burnRatePerHour: 0, exhaustsBeforeReset: false, paceStatus: "", ...more }) as UsageWindow;

test("outer ring the five hours, inner the fullest week", () => {
  const r = quotaRings([w("seven_day", 40), w("five_hour", 20), w("seven_day_opus", 70)]);
  assert.equal(r.outer?.key, "five_hour");
  assert.equal(r.inner?.key, "seven_day_opus");
});

test("one ring when only one of them is read; the fullest window when neither", () => {
  const week = quotaRings([w("seven_day", 40)]);
  assert.equal(week.outer, undefined);
  assert.equal(week.inner?.key, "seven_day");
  assert.equal(quotaRings([w("window_1440m", 10), w("window_60m", 30)]).outer?.key, "window_60m");
  assert.deepEqual(quotaRings([]), { outer: undefined });
});

test("groups of models: the fullest group's week", () => {
  const r = quotaRings([w("seven_day", 9, { label: "Gemini Models" }), w("seven_day", 55, { label: "Claude and GPT models" })]);
  assert.equal(r.inner?.label, "Claude and GPT models");
  assert.equal(r.outer, undefined);
});

test("tone: running out before the reset or nearly full is warn, full is full", () => {
  assert.equal(quotaTone(w("five_hour", 20)), "ok");
  assert.equal(quotaTone(w("five_hour", 20, { exhaustsBeforeReset: true })), "warn");
  assert.equal(quotaTone(w("five_hour", 85)), "warn");
  assert.equal(quotaTone(w("five_hour", 100)), "full");
});

test("what is left: the rest of the window, kept within the circle", () => {
  assert.equal(remainingPct(63.6), 36);
  assert.equal(remainingPct(0), 100);
  assert.equal(remainingPct(-3), 100);
  assert.equal(remainingPct(130), 0);
  assert.equal(remainingPct(Number.NaN), 100);
});
