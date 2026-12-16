import type { Machine } from "@aide/proto/local";
import { AgentUpdateState } from "@aide/proto/machine";
import { bridgeView } from "./connections";

/**
 * What can be updated now, every machine's (所有者 2026-12-16: "Claude Code 有更新、DSH 插件有更新都没有提醒", 样式 A): a
 * coding agent's command line with a newer version out, DSH's Aide plugin out of date, Aide itself on a machine with a
 * newer release found. Only what can be done now: a machine that is off, or can't be reached, waits. The Android app's
 * model/Updates.kt says the same.
 */
export type PendingUpdate = {
  machine: Machine;
  kind: "agent" | "dshPlugin" | "aide";
  /** The coding agent ("deepseek" for its plugin; "" for Aide). */
  agent: string;
  from: string;
  to: string;
};

export function pendingUpdates(machines: readonly Machine[]): PendingUpdate[] {
  const out: PendingUpdate[] = [];
  for (const m of machines) {
    if (!((m.online || m.local) && !m.unreachable)) continue;
    const agents = (m.status?.agents ?? []).filter((a) => !a.hidden);
    for (const a of agents) {
      const u = a.update;
      if (a.available && u?.state === AgentUpdateState.AVAILABLE && u.latest) out.push({ machine: m, kind: "agent", agent: a.name, from: a.version, to: u.latest });
    }
    const d = agents.find((a) => a.name === "deepseek");
    if (d?.available && bridgeView(d.dshBridge) === "outdated") out.push({ machine: m, kind: "dshPlugin", agent: "deepseek", from: d.dshBridge?.version ?? "", to: d.dshBridge?.latestVersion ?? "" });
    const su = m.status?.selfUpdate;
    if (su && !su.unsupported && su.available && !su.waiting) out.push({ machine: m, kind: "aide", agent: "", from: m.status?.version || m.version, to: su.available });
  }
  return out;
}
