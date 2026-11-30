import type { AgentStatus } from "@aide/proto/machine";
import type { Session, SessionEvent } from "@aide/proto/session";

export type QuotaReading = {
  key: string;
  prefix: string;
  usedPct: number;
  remainingPct: number;
  tone: "ok" | "warn" | "bad";
};

export type TelemetrySnapshot = {
  /** How full the context is (the latest request's prompt, as the agent says); 0: not said. */
  contextUsed: number;
  contextMax: number;
  contextRatio: number;
  tokPerSec: number;
  quotas: QuotaReading[];
};

export type StreamRateState = {
  turnSeq: bigint;
  startMs: number;
  baseChars: number;
  lastChars: number;
  lastRate: number;
};

/** Short model group name ("Gemini Models" -> "Gemini", "Claude and GPT models" -> "Claude/GPT"). */
export function shortUsageGroup(label: string): string {
  return label
    .replace(/\s+models?$/i, "")
    .replace(/\s+and\s+/gi, "/")
    .trim();
}

/** Compact token formatting without middle-dot separators (e.g. 950 -> "950", 38420 -> "38.4K", 1250000 -> "1.25M"). */
export function formatCompactTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return "0";
  if (tokens >= 1_000_000) {
    const v = tokens / 1_000_000;
    return `${v >= 10 ? v.toFixed(1) : Number(v.toFixed(2))}M`;
  }
  if (tokens >= 1_000) {
    const v = tokens / 1_000;
    return `${v >= 100 ? Math.round(v) : Number(v.toFixed(1))}K`;
  }
  return String(Math.round(tokens));
}

export function formatTokPerSec(rate: number): string {
  if (!Number.isFinite(rate) || rate <= 0) return "";
  return rate >= 100 ? String(Math.round(rate)) : rate.toFixed(1);
}

/** Formats a protobuf Timestamp as 24-hour local HH:MM for quota update labels (工单 #217). */
export function formatUsageClock(ts: { seconds: bigint; nanos: number } | undefined): string {
  if (!ts || ts.seconds <= 0n) return "";
  return new Date(Number(ts.seconds) * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
}

/** Formats remaining cache seconds as M:SS (工单 #214). */
export function formatCountdown(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return `${m}:${String(rem).padStart(2, "0")}`;
}

function tsMs(ts: { seconds: bigint; nanos: number } | undefined): number {
  if (!ts) return 0;
  return Number(ts.seconds) * 1000 + Math.round(ts.nanos / 1_000_000);
}

function fallbackModelContextWindow(modelId: string): number {
  const s = modelId.trim();
  if (!s) return 0;
  if (/\[1m\]$/i.test(s)) return 1_000_000;
  const normalized = s.replace(/^\[\s*"[^"]*"\s*,\s*"([^"]*)"\s*\]$/, "$1").toLowerCase();
  const base = normalized.split(/[/:]/).pop() ?? normalized;
  if (base.startsWith("gemini") || normalized.startsWith("gemini")) return 1_000_000;
  if (base.startsWith("claude") || normalized.startsWith("claude")) return 200_000;
  if (base.startsWith("deepseek") || normalized.startsWith("deepseek")) return 128_000;
  return 0;
}

/** Resolves the effective model's context window from AgentStatus + catalog models (or [1m] / family fallback when 0, 工单 #218). */
export function resolveContextWindow(agent: AgentStatus | undefined, modelId = "", sessionModel = ""): number {
  if (!agent) return fallbackModelContextWindow(modelId || sessionModel);
  let models = agent.models ?? [];
  let fallbackOwn = agent.own?.model ?? "";
  if (models.length === 0 && agent.modelCatalogs?.length) {
    const known = agent.modelCatalogs.filter((c) => c.state === "known" && c.models.length > 0);
    if (known.length > 0) {
      const latest = known.reduce((x, y) => (y.observedAtUnixMs > x.observedAtUnixMs ? y : x));
      models = latest.models;
      if (!fallbackOwn) fallbackOwn = latest.defaultModel || latest.currentModel || "";
    }
  }
  const target = modelId || sessionModel || agent.defaults?.model || fallbackOwn || "";
  if (target) {
    const found = models.find((m) => m.id === target || m.resolved === target);
    if (found && found.contextWindow > 0) return found.contextWindow;
    const fb = fallbackModelContextWindow(found?.resolved || target);
    if (fb > 0) return fb;
  } else if (models.length > 0) {
    if (models[0].contextWindow > 0) return models[0].contextWindow;
    const fb = fallbackModelContextWindow(models[0].resolved || models[0].id);
    if (fb > 0) return fb;
  }
  return 0;
}

/**
 * Pure, zero-timer calculation of context usage, output throughput (tok/s), and remaining plan quotas.
 * Never ticks on an interval, so idle pages incur zero DOM mutations.
 */
export function computeTelemetry({
  agent,
  modelId = "",
  session,
  events,
  draft = "",
  streamState,
  nowMs,
  windowLabel,
}: {
  agent?: AgentStatus;
  modelId?: string;
  session?: Session;
  events?: readonly SessionEvent[];
  draft?: string;
  streamState?: StreamRateState;
  nowMs?: number;
  windowLabel: (key: string) => string;
}): TelemetrySnapshot {
  const contextMax = resolveContextWindow(agent, modelId, session?.model ?? "");

  // A turn's input/output add up every model request of the turn (and the session's, every turn):
  // they are not how full the context is. Only contextTokens is; without it the meter has no reading.
  let contextUsed = 0;
  let tokPerSec = 0;
  let rateDone = false;

  if (events && events.length > 0) {
    for (let i = events.length - 1; i >= 0; i--) {
      const ev = events[i];
      if (ev.kind.case !== "turnCompleted") continue;
      const u = ev.kind.value.usage;
      if (contextUsed === 0) contextUsed = Number(u?.contextTokens ?? 0n);
      const outTok = Number(u?.outputTokens ?? 0n);
      if (outTok > 0 && !rateDone) {
        rateDone = true; // the latest turn's rate, or none: never an older turn's
        const endMs = tsMs(ev.ts);
        let startMs = 0;
        for (let j = i - 1; j >= 0; j--) {
          if (events[j].kind.case === "turnStarted") {
            startMs = tsMs(events[j].ts);
            break;
          }
        }
        // No start among the loaded events: no rate (not one measured from 1970).
        const dtSec = startMs > 0 && endMs > startMs ? (endMs - startMs) / 1000 : 0;
        if (dtSec >= 0.15) tokPerSec = outTok / dtSec;
      }
      if (contextUsed > 0 && rateDone) break;
    }

    if (draft.length === 0 && streamState) {
      // Between replies (a tool runs): the next draft is a new reply, measured from its own start.
      streamState.startMs = 0;
    } else if (draft.length > 0 && streamState) {
      let activeTurnSeq = 0n;
      for (let i = events.length - 1; i >= 0; i--) {
        if (events[i].kind.case === "turnStarted") {
          activeTurnSeq = events[i].seq;
          break;
        }
      }
      const at = nowMs ?? Date.now();
      // A new turn, or a new reply in the turn (the draft restarted: seen empty, or shorter than it was).
      if (streamState.turnSeq !== activeTurnSeq || streamState.startMs === 0 || draft.length < streamState.lastChars) {
        streamState.turnSeq = activeTurnSeq;
        streamState.startMs = at;
        streamState.baseChars = draft.length;
        streamState.lastChars = draft.length;
        streamState.lastRate = 0;
      } else if (draft.length !== streamState.lastChars) {
        streamState.lastChars = draft.length;
        const dtSec = (at - streamState.startMs) / 1000;
        const deltaChars = draft.length - streamState.baseChars;
        if (dtSec >= 0.2 && deltaChars > 0) {
          streamState.lastRate = deltaChars / 3.6 / dtSec;
        }
      }
      if (streamState.lastRate > 0) tokPerSec = streamState.lastRate;
    }
  }

  const progUsage = session?.progress?.usage;
  // The session's latest turn's (progress.usage's tokens are the session's sum: never the context).
  if (contextUsed === 0 && progUsage) contextUsed = Number(progUsage.contextTokens ?? 0n);
  if (tokPerSec === 0 && progUsage && (session?.progress?.turnCount ?? 0) === 1) {
    const outTok = Number(progUsage.outputTokens);
    const startMs = tsMs(session?.createdAt);
    const endMs = tsMs(session?.updatedAt);
    const dtSec = endMs > startMs ? (endMs - startMs) / 1000 : 0;
    if (outTok > 0 && dtSec >= 0.5 && dtSec <= 600) {
      tokPerSec = outTok / dtSec;
    }
  }

  const contextRatio = contextMax > 0 && contextUsed > 0 ? Math.min(1, contextUsed / contextMax) : 0;

  const rawWindows = agent?.usage?.windows ?? [];
  const activeHint = (modelId || session?.model || agent?.defaults?.model || agent?.own?.model || "").toLowerCase();
  const sortedWindows = [...rawWindows].sort((x, y) => {
    const xg = shortUsageGroup(x.label).toLowerCase();
    const yg = shortUsageGroup(y.label).toLowerCase();
    const xMatch = xg && activeHint && xg.split("/").some((p) => activeHint.includes(p.trim())) ? 1 : 0;
    const yMatch = yg && activeHint && yg.split("/").some((p) => activeHint.includes(p.trim())) ? 1 : 0;
    return yMatch - xMatch;
  });
  const quotas: QuotaReading[] = sortedWindows.slice(0, 2).map((w, idx) => {
    const usedPct = Math.max(0, Math.min(100, Math.round(w.utilization)));
    const remainingPct = Math.max(0, 100 - usedPct);
    const grp = shortUsageGroup(w.label);
    const win = windowLabel(w.key);
    const prefix = [grp, win].filter(Boolean).join(" ");
    const tone: QuotaReading["tone"] = remainingPct <= 10 ? "bad" : remainingPct <= 25 ? "warn" : "ok";
    return { key: `${w.key}:${w.label}:${idx}`, prefix, usedPct, remainingPct, tone };
  });

  return { contextUsed, contextMax, contextRatio, tokPerSec, quotas };
}
