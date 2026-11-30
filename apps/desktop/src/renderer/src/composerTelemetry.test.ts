import { test } from "node:test";
import assert from "node:assert/strict";
import { computeTelemetry, formatCompactTokens, formatCountdown, formatTokPerSec, formatUsageClock, resolveContextWindow, type StreamRateState } from "./composerTelemetry.ts";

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
          usage: { inputTokens: 36_000n, outputTokens: 240n, contextTokens: 30_000n },
        },
      },
    },
  ] as never;

  const snap = computeTelemetry({ agent, events, windowLabel: winLabel });
  assert.equal(snap.contextMax, 200_000);
  assert.equal(snap.contextUsed, 30_000);
  assert.ok(Math.abs(snap.contextRatio - 30_000 / 200_000) < 1e-6);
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
    progress: { turnCount: 1, usage: { inputTokens: 12_000n, outputTokens: 300n, contextTokens: 11_000n } },
    createdAt: { seconds: 100n, nanos: 0 },
    updatedAt: { seconds: 106n, nanos: 0 },
  } as never;
  const fallback = computeTelemetry({ session, windowLabel: winLabel });
  assert.equal(fallback.contextUsed, 11_000);
  assert.ok(Math.abs(fallback.tokPerSec - 50) < 0.01);
});

const sonnet = {
  name: "claude",
  models: [{ id: "sonnet", resolved: "", contextWindow: 200_000 }],
  modelCatalogs: [],
  own: { model: "sonnet" },
} as never;

test("the context meter reads only contextTokens, never a turn's or the session's summed tokens", () => {
  // A tool-heavy Claude turn: its result adds up 12 requests of ~80K context each.
  const turn = (contextTokens?: bigint) => [
    { seq: 1n, ts: { seconds: 1000n, nanos: 0 }, kind: { case: "turnStarted", value: {} } },
    {
      seq: 2n,
      ts: { seconds: 1100n, nanos: 0 },
      kind: { case: "turnCompleted", value: { usage: { inputTokens: 12n * 80_000n, outputTokens: 4000n, contextTokens } } },
    },
  ];
  const unsaid = computeTelemetry({ agent: sonnet, events: turn() as never, windowLabel: winLabel });
  assert.equal(unsaid.contextUsed, 0);
  assert.equal(unsaid.contextRatio, 0);
  assert.equal(unsaid.contextMax, 200_000);
  const said = computeTelemetry({ agent: sonnet, events: turn(81_000n) as never, windowLabel: winLabel });
  assert.equal(said.contextUsed, 81_000);
  assert.ok(Math.abs(said.contextRatio - 81_000 / 200_000) < 1e-6);

  // A later turn that says no context leaves the latest that did.
  const later = [
    ...turn(81_000n),
    { seq: 3n, ts: { seconds: 1200n, nanos: 0 }, kind: { case: "turnStarted", value: {} } },
    { seq: 4n, ts: { seconds: 1210n, nanos: 0 }, kind: { case: "turnCompleted", value: { usage: { inputTokens: 0n, outputTokens: 0n } } } },
  ];
  assert.equal(computeTelemetry({ agent: sonnet, events: later as never, windowLabel: winLabel }).contextUsed, 81_000);

  // The Bots composer has no events: the session's progress. Its summed tokens are not the context.
  const session = (contextTokens?: bigint) =>
    ({ model: "", progress: { turnCount: 9, usage: { inputTokens: 2_400_000n, outputTokens: 30_000n, contextTokens } } }) as never;
  assert.equal(computeTelemetry({ agent: sonnet, session: session(), windowLabel: winLabel }).contextUsed, 0);
  const fromProgress = computeTelemetry({ agent: sonnet, session: session(120_000n), windowLabel: winLabel });
  assert.equal(fromProgress.contextUsed, 120_000);
  assert.ok(Math.abs(fromProgress.contextRatio - 0.6) < 1e-6);
});

test("a completed turn whose turnStarted is not loaded gives no rate", () => {
  const events = [
    {
      seq: 2n,
      ts: { seconds: 1100n, nanos: 0 },
      kind: { case: "turnCompleted", value: { usage: { inputTokens: 1000n, outputTokens: 4000n } } },
    },
  ] as never;
  const snap = computeTelemetry({ agent: sonnet, events, windowLabel: winLabel });
  assert.equal(snap.tokPerSec, 0);
  assert.equal(formatTokPerSec(snap.tokPerSec), "");
});

test("the live rate of a reply after a tool call is measured from that reply's start", () => {
  const turnStarted = { seq: 5n, ts: { seconds: 2000n, nanos: 0 }, kind: { case: "turnStarted", value: { turn: 2 } } };
  const toolCall = { seq: 6n, ts: { seconds: 2002n, nanos: 0 }, kind: { case: "toolCall", value: {} } };
  for (const seenEmpty of [true, false]) {
    const ss: StreamRateState = { turnSeq: 0n, startMs: 0, baseChars: 0, lastChars: 0, lastRate: 0 };
    const ev1 = [turnStarted] as never;
    computeTelemetry({ events: ev1, draft: "Let", streamState: ss, nowMs: 1_000_000, windowLabel: winLabel });
    const first = computeTelemetry({ events: ev1, draft: "Let" + "x".repeat(360), streamState: ss, nowMs: 1_002_000, windowLabel: winLabel });
    assert.ok(Math.abs(first.tokPerSec - 50) < 0.1);
    // The tool runs for 30 s (the draft is cleared: seen empty, or not when renders were batched),
    // then the second reply streams at the same speed.
    const ev2 = [turnStarted, toolCall] as never;
    if (seenEmpty) computeTelemetry({ events: ev2, draft: "", streamState: ss, nowMs: 1_003_000, windowLabel: winLabel });
    computeTelemetry({ events: ev2, draft: "Now I", streamState: ss, nowMs: 1_032_000, windowLabel: winLabel });
    const second = computeTelemetry({ events: ev2, draft: "Now I" + "y".repeat(360), streamState: ss, nowMs: 1_034_000, windowLabel: winLabel });
    assert.ok(Math.abs(second.tokPerSec - 50) < 0.1, `seen empty ${seenEmpty}: ${second.tokPerSec}`);
  }
});

test("resolveContextWindow falls back to gemini/claude/deepseek family windows when contextWindow is 0 (#218)", () => {
  const zeroModels = {
    name: "antigravity",
    models: [
      { id: "gemini-2.5-pro", resolved: "", contextWindow: 0 },
      { id: "claude-sonnet-4-5", resolved: "", contextWindow: 0 },
      { id: '["deepseek","deepseek-reasoner"]', resolved: "", contextWindow: 0 },
    ],
    modelCatalogs: [],
  } as never;
  assert.equal(resolveContextWindow(zeroModels, "gemini-2.5-pro"), 1_000_000);
  assert.equal(resolveContextWindow(zeroModels, "claude-sonnet-4-5"), 200_000);
  assert.equal(resolveContextWindow(zeroModels, '["deepseek","deepseek-reasoner"]'), 128_000);
  assert.equal(resolveContextWindow(undefined, "", "gemini-2.5-flash"), 1_000_000);
  assert.equal(formatCountdown(252), "4:12");
  assert.equal(formatUsageClock(undefined), "");
  assert.match(formatUsageClock({ seconds: 1_700_000_000n, nanos: 0 }), /^\d{2}:\d{2}$/);
});
