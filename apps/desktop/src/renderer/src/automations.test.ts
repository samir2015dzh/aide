import { test } from "node:test";
import assert from "node:assert/strict";
import { clock, kindName, kindNumber, machineTime, outcomeName, scheduleWords, zoneText } from "./automations.ts";

// The Chinese words, as settings.json has them.
const zh: Record<string, string> = {
  "automations.when.hourly": "每小时第 {{minute}} 分",
  "automations.when.daily": "每天 {{time}}",
  "automations.when.weekdays": "每个工作日 {{time}}",
  "automations.when.weekly": "每{{day}} {{time}}",
  "automations.when.none": "没有时间表",
  "automations.days.0": "周日",
  "automations.days.5": "周五",
};
const t = ((key: string, values: Record<string, unknown> = {}) => (zh[key] ?? key).replace(/\{\{(\w+)\}\}/g, (_, k) => String(values[k]))) as never;

test("scheduleWords says each kind as the owner reads it", () => {
  assert.equal(scheduleWords(t, { kind: 3, hour: 9, minute: 0, weekday: 0 }), "每个工作日 09:00");
  assert.equal(scheduleWords(t, { kind: 2, hour: 18, minute: 5, weekday: 0 }), "每天 18:05");
  assert.equal(scheduleWords(t, { kind: 1, hour: 0, minute: 7, weekday: 0 }), "每小时第 07 分");
  assert.equal(scheduleWords(t, { kind: 4, hour: 17, minute: 30, weekday: 5 }), "每周五 17:30");
  assert.equal(scheduleWords(t, { kind: 4, hour: 8, minute: 0, weekday: 0 }), "每周日 08:00");
  assert.equal(scheduleWords(t, undefined), "没有时间表");
  assert.equal(scheduleWords(t, { kind: 0, hour: 0, minute: 0, weekday: 0 }), "没有时间表");
});

test("kinds and outcomes by number, as the machine's enums have them", () => {
  assert.equal(kindName(1), "hourly");
  assert.equal(kindName(4), "weekly");
  assert.equal(kindName(0), undefined);
  assert.equal(kindNumber("weekdays"), 3);
  assert.equal(outcomeName({ outcome: 1 }), "started");
  assert.equal(outcomeName({ outcome: 3 }), "missed");
  assert.equal(outcomeName(undefined), undefined);
  assert.equal(clock(7, 5), "07:05");
});

test("zoneText names the machine's zone and its offset", () => {
  assert.equal(zoneText("Asia/Shanghai", 8 * 3600), "Asia/Shanghai (UTC+8)");
  assert.equal(zoneText("", 5.5 * 3600), "UTC+5:30");
  assert.equal(zoneText("EST", -5 * 3600), "EST (UTC-5)");
});

test("machineTime reads an instant on the machine's clock, by its zone or else its offset", () => {
  const d = new Date("2026-11-30T01:00:00Z");
  assert.match(machineTime(d, "en", "Asia/Shanghai", 8 * 3600), /09:00/);
  assert.match(machineTime(d, "en", "CST", 8 * 3600), /09:00/);
  assert.match(machineTime(d, "en", "America/New_York", -5 * 3600), /20:00/);
});
