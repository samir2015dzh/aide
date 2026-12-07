import type { ContinueSessionOnProgress, ContinueTarget } from "@aide/proto/local";

/**
 * Continue On (工单 #250, docs/continue-on.md): a session moved to another of the owner's machines from this device,
 * as its page and menus say it. What the owner's device answers (ListContinueTargets, ContinueSessionOn's stages)
 * worded here; the moves under way kept in the window (ContinueOn.tsx; a name of its own, for case-blind file systems).
 */

/** A move this window asked for: its stage as last heard, or how it failed (then retried or put away). */
export type Move = {
  sessionId: string;
  machineId: string;
  machineName: string;
  stage: string;
  sent: bigint;
  total: bigint;
  /** It failed: what the owner is told, worded. */
  error?: string;
  /** Where it went once done. */
  newSessionId?: string;
};

/** A move's stage as a line of common:continueOn.stage, with its args. */
export function stageLine(m: Move): { key: string; args: Record<string, string | number> } {
  const machine = m.machineName;
  if (m.error !== undefined) return { key: "continueOn.failed", args: { machine } };
  if (m.stage === "sending" && m.total > 0n) {
    const percent = Number((m.sent * 100n) / m.total);
    return { key: "continueOn.stage.sendingPercent", args: { machine, percent: Math.min(100, percent), size: size(m.total) } };
  }
  const known = ["waiting", "preparing", "sending", "restoring", "finishing", "done"];
  return { key: `continueOn.stage.${known.includes(m.stage) ? m.stage : "preparing"}`, args: { machine } };
}

/** The move with what the owner's device said of it next. */
export function stepped(m: Move, p: Pick<ContinueSessionOnProgress, "stage" | "sent" | "total" | "session">): Move {
  return {
    ...m,
    stage: p.stage,
    sent: p.stage === "sending" || p.stage === "restoring" ? p.sent : m.sent,
    total: p.total > 0n ? p.total : m.total,
    newSessionId: p.session?.sessionId || m.newSessionId,
  };
}

/** Whether it can still be called off from here: before the other machine makes the session of it. */
export const cancellable = (m: Move) => m.error === undefined && ["waiting", "preparing", "sending"].includes(m.stage);

/**
 * Why a machine can't take it, as a key of common (with its args) — the reasons aided worded for people as
 * common:errors.<code> — or, a reason the app has no words for, as aided said it.
 */
export function whyNot(t: Pick<ContinueTarget, "available" | "reason" | "code" | "machineName">, has: (key: string) => boolean): { key: string; args?: Record<string, string> } | { text: string } | null {
  if (t.available) return null;
  if (t.code === "offline") return { key: "continueOn.offline", args: { machine: t.machineName } };
  if (t.code === "unreachable") return { key: "continueOn.unreachable", args: { machine: t.machineName } };
  if (t.code && has(`errors.${t.code}`)) return { key: `errors.${t.code}` };
  return { text: t.reason };
}

function size(n: bigint): string {
  const mib = Number(n) / (1 << 20);
  return mib >= 10 ? `${Math.round(mib)} MB` : mib >= 0.1 ? `${mib.toFixed(1)} MB` : `${Math.max(1, Math.round(Number(n) / 1024))} KB`;
}
