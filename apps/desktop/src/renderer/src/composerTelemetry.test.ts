import { test } from "node:test";
import assert from "node:assert/strict";
import { computeTelemetry, formatCompactTokens, formatTokPerSec, type StreamRateState } from "./composerTelemetry.ts";

const winLabel = (k: string) => (k === "five_hour" ? "5h" : k === "seven_day" ? "周" : k);

test("formatCompactTokens and formatTokPerSec format numbers cleanly without middle dots", () => {
  assert.equal(formatCompactTokens(0), "0");
  assert.equal(formatCompactTokens(840), "840");
  assert.equal(formatCompactTokens(38_420), "38.4K");
  assert.equal(formatCompactTokens(200_000), "200K");
  assert.equal(formatCompactTokens(1_048_576), "1.05M");
  assert.equal(formatTokPerSec(0), "");
  assert.equal(formatTokPerSec(54.24), "54.2");
  assert.equal(formatTokPerSec(128.6), "129");
});

test("computeTelemetry derives context ratio, completed turn tok/s, and remaining quotas truthfully", () => {
  const agent = {
    name: "claude",
    models: [{ id: "sonnet", resolved: "claude-sonnet-5-5", contextWindow: 200_000 }],
    modelCatalogs: [],
    own: { model: "sonnet" },
    usage: {
      windows: [
        { key: "five_hour", label: "", utilization: 22.4 },
        { key: "seven_day", label: "", utilization: 81.2 },
      ],
    },
  } as never;
  const events = [
    {
      seq: 1n,
      ts: { seconds: 1000n, nanos: 0 },
      kind: { case: "turnStarted", value: { turn: 1 } },
    },
    {
      seq: 2n,
      ts: { seconds: 1004n, nanos: 0 },
      kind: {
        case: "turnCompleted",
        value: {
          turn: 1,
          usage: { inputTokens: 36_000n, outputTokens: 240n },
        },
      },
    },
  ] as never;

  const snap = computeTelemetry({ agent, events, windowLabel: winLabel });
  assert.equal(snap.contextMax, 200_000);
  assert.equal(snap.contextUsed, 36_240);
  assert.ok(Math.abs(snap.contextRatio - 36_240 / 200_000) < 1e-6);
  assert.ok(Math.abs(snap.tokPerSec - 60) < 1e-6);
  assert.deepEqual(snap.quotas, [
    { key: "five_hour::0", prefix: "5h", usedPct: 22, remainingPct: 78, tone: "ok" },
    { key: "seven_day::1", prefix: "周", usedPct: 81, remainingPct: 19, tone: "warn" },
  ]);
});

test("computeTelemetry estimates live streaming tok/s only when draft advances", () => {
  const streamState: StreamRateState = { turnSeq: 0n, startMs: 0, baseChars: 0, lastChars: 0, lastRate: 0 };
  const events = [
    {
      seq: 5n,
      ts: { seconds: 2000n, nanos: 0 },
      kind: { case: "turnStarted", value: { turn: 2 } },
    },
  ] as never;
  const first = computeTelemetry({ events, draft: "hello ", streamState, nowMs: 2_000_000, windowLabel: winLabel });
  assert.equal(first.tokPerSec, 0);

  const second = computeTelemetry({
    events,
    draft: "hello " + "x".repeat(360),
    streamState,
    nowMs: 2_002_000,
    windowLabel: winLabel,
  });
  assert.ok(Math.abs(second.tokPerSec - 50) < 0.1);

  const session = {
    model: "",
    progress: { turnCount: 1, usage: { inputTokens: 12_000n, outputTokens: 300n } },
    createdAt: { seconds: 100n, nanos: 0 },
    updatedAt: { seconds: 106n, nanos: 0 },
  } as never;
  const fallback = computeTelemetry({ session, windowLabel: winLabel });
  assert.equal(fallback.contextUsed, 12_300);
  assert.ok(Math.abs(fallback.tokPerSec - 50) < 0.01);
});
