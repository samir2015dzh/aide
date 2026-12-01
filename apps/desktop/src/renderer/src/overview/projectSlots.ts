import type { Machine } from "@aide/proto/local";
import type { Session } from "@aide/proto/session";

export type MapProject = {
  key: string;
  machineId: string;
  projectId: string;
  name: string;
  agent?: string;
  machineName: string;
  online: boolean;
};

export type ProjectSlot =
  | { kind: "project"; project: MapProject }
  | {
      kind: "cluster";
      key: string;
      machineId: string;
      machineName: string;
      online: boolean;
      hasActive: boolean;
      projects: MapProject[];
    };

export const projectKey = (m: string, p: string) => `p:${m}/${p}`;
export const clusterKey = (m: string) => `pc:${m}`;

/**
 * Groups the map's right-hand project column per machine so many folders never crowd the stage
 * or push another machine's projects off the bottom:
 * - Active projects (live session running/waiting/failed) or the currently picked project always float out.
 * - Remaining idle projects stay inline when <= 2 (so small setups stay directly clickable as before),
 *   and fold into one per-machine cluster card once there are >= 3 idle projects on that machine.
 * - When the total slots across all machines still exceed maxSlots, a machine's idle projects fold
 *   even at 2, and if still over maxSlots the tail folds into `overflow`.
 */
export function buildProjectSlots({
  machines,
  projects,
  live,
  only,
  pick = "",
  maxSlots = 6,
  idleFoldThreshold = 3,
}: {
  machines: readonly Pick<Machine, "machineId" | "machineName" | "online" | "local">[];
  projects: readonly { machineId: string; projectId: string; name?: string; agents?: readonly string[] }[];
  live: readonly Pick<Session, "machineId" | "projectId" | "agent">[];
  only: boolean;
  pick?: string;
  maxSlots?: number;
  idleFoldThreshold?: number;
}): { slots: ProjectSlot[]; overflow: MapProject[] } {
  const byProject = new Map<string, number>();
  for (const s of live) {
    const k = projectKey(s.machineId, s.projectId);
    byProject.set(k, (byProject.get(k) ?? 0) + 1);
  }
  const machineById = new Map(machines.map((m) => [m.machineId, m]));
  const onlineOf = (id: string) => machineById.get(id)?.online ?? false;
  const nameOf = (id: string) => machineById.get(id)?.machineName ?? "";

  const all = new Map<string, MapProject>();
  for (const s of live) {
    const key = projectKey(s.machineId, s.projectId);
    all.set(key, {
      key,
      machineId: s.machineId,
      projectId: s.projectId,
      name: s.projectId,
      agent: s.agent,
      machineName: nameOf(s.machineId),
      online: onlineOf(s.machineId),
    });
  }
  for (const p of projects) {
    const key = projectKey(p.machineId, p.projectId);
    all.set(key, {
      key,
      machineId: p.machineId,
      projectId: p.projectId,
      name: p.name?.trim() || p.projectId,
      agent: p.agents && p.agents.length === 1 ? p.agents[0] : undefined,
      machineName: nameOf(p.machineId),
      online: onlineOf(p.machineId),
    });
  }

  const machineOrder: string[] = [];
  const seen = new Set<string>();
  for (const m of machines) {
    seen.add(m.machineId);
    machineOrder.push(m.machineId);
  }
  for (const p of all.values()) {
    if (!seen.has(p.machineId)) {
      seen.add(p.machineId);
      machineOrder.push(p.machineId);
    }
  }

  const grouped = new Map<string, MapProject[]>();
  for (const p of all.values()) {
    const list = grouped.get(p.machineId);
    if (list) list.push(p);
    else grouped.set(p.machineId, [p]);
  }

  const build = (threshold: number): ProjectSlot[] => {
    const out: ProjectSlot[] = [];
    for (const mid of machineOrder) {
      const list = grouped.get(mid);
      if (!list?.length) continue;
      // Preserve live projects first, then picked, then original order.
      const sorted = [...list].sort(
        (a, b) =>
          Number((byProject.get(b.key) ?? 0) > 0) - Number((byProject.get(a.key) ?? 0) > 0) ||
          Number(b.key === pick) - Number(a.key === pick),
      );
      const pinned: MapProject[] = [];
      const idle: MapProject[] = [];
      for (const p of sorted) {
        if ((byProject.get(p.key) ?? 0) > 0 || p.key === pick) pinned.push(p);
        else idle.push(p);
      }
      for (const p of pinned) out.push({ kind: "project", project: p });
      if (idle.length >= threshold) {
        out.push({
          kind: "cluster",
          key: clusterKey(mid),
          machineId: mid,
          machineName: nameOf(mid),
          online: onlineOf(mid),
          hasActive: pinned.length > 0,
          projects: idle,
        });
      } else {
        for (const p of idle) out.push({ kind: "project", project: p });
      }
    }
    return out;
  };

  let slots = build(idleFoldThreshold);
  // If multiple machines still exceed the stage budget, tighten folding to >= 2 idle projects per machine first.
  if (!only && slots.length > maxSlots && idleFoldThreshold > 2) {
    slots = build(2);
  }
  if (slots.length <= maxSlots) return { slots, overflow: [] };

  const shown = slots.slice(0, maxSlots - 1);
  const restSlots = slots.slice(maxSlots - 1);
  const overflow = restSlots.flatMap((s) => (s.kind === "project" ? [s.project] : s.projects));
  return { slots: shown, overflow };
}
