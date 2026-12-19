import type { UsageWindow } from "@aide/proto/machine";

// 会话顶栏额度徽章的两圈（#304，所有者 2026-12-19，附参考图）：外圈 5 小时限额，内圈每周限额，各自按剩余画弧
// （所有者裁定「改成剩余吧」）、按快慢着色。

/** How a window stands: fine, running out before it resets (or less than 15% left), or used up. */
export type QuotaTone = "ok" | "warn" | "full";

export function quotaTone(w: Pick<UsageWindow, "utilization" | "exhaustsBeforeReset">): QuotaTone {
  if (w.utilization >= 100) return "full";
  return w.exhaustsBeforeReset || w.utilization >= 85 ? "warn" : "ok";
}

function fullest(ws: UsageWindow[]): UsageWindow | undefined {
  return ws.reduce<UsageWindow | undefined>((a, b) => (!a || b.utilization > a.utilization ? b : a), undefined);
}

/**
 * The windows the two rings draw: outer the five-hour limit, inner the week. A model's own week (seven_day_opus …)
 * is a week too, and the fullest week (the least left) is the one that stops work; with groups of models
 * (Antigravity) the fullest group. With neither (a day's limit, minutes), the fullest window takes the outer ring alone.
 */
export function quotaRings(windows: UsageWindow[]): { outer?: UsageWindow; inner?: UsageWindow } {
  const outer = fullest(windows.filter((w) => w.key === "five_hour"));
  const inner = fullest(windows.filter((w) => w.key.startsWith("seven_day")));
  if (!outer && !inner) return { outer: fullest(windows) };
  return { outer, inner };
}

/** What is left of a window, in percent, 0 to 100: its ring's arc (on a circle of path length 100) and its number. */
export function remainingPct(utilization: number): number {
  if (!Number.isFinite(utilization)) return 100;
  return 100 - Math.min(100, Math.max(0, Math.round(utilization)));
}
