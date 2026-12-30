import { create } from "@bufbuild/protobuf";
import { GrantSpecSchema, type Client, type GrantSpec, type Project } from "@aide/proto/local";

/**
 * A personal agent's scope, as edited in the approval window and the
 * agent's page: which projects (machine/project), coding agents and
 * lifetime.
 */
export interface ScopeChoice {
  allProjects: boolean;
  /** "machineID/projectID". */
  projects: ReadonlySet<string>;
  /** Machines named by an existing grant whose projects are not currently loaded (e.g. offline). */
  unloadedMachines?: ReadonlySet<string>;
  /** Project IDs named by an existing grant not matched by any currently loaded project. */
  unloadedProjects?: ReadonlySet<string>;
  /** Every coding agent, including ones installed later. */
  allAgents: boolean;
  agents: ReadonlySet<string>;
  /** 0: it doesn't expire. */
  ttlDays: number;
  /** May run commands on its machines (WO #6); kept as the grant has it. */
  machineExec?: boolean;
}

/** The lifetimes the owner picks from, in days; 0 is long-lived, until revoked. */
export const ttlChoices = [0, 7, 30, 90] as const;

/** The expires_at of a grant that doesn't expire (NO_EXPIRY_UNIX in rust/crates/aide-identity, 9999-12-31 23:59:59 UTC). */
const noExpirySeconds = 253_402_300_799n;

/** Whether a grant lasts until it is revoked: Her's, and the owner's agents approved without a lifetime. */
export function longLived(client: Client): boolean {
  return (client.expiresAt?.seconds ?? 0n) >= noExpirySeconds;
}

/** A new grant's scope: long-lived (WO #3). */
export function defaultScope(): ScopeChoice {
  return { allProjects: false, projects: new Set(), allAgents: true, agents: new Set(), ttlDays: 0 };
}

/** A grant's scope; "*" (or nothing) means all, as a relay may store it. */
export function scopeOfClient(client: Client, projects: Project[]): ScopeChoice {
  const machines = (client.spec?.machineIds ?? []).filter((m) => m !== "*");
  const ids = (client.spec?.projectIds ?? []).filter((p) => p !== "*");
  const named = (client.spec?.agents ?? []).filter((a) => a !== "*");
  const allProjects = machines.length === 0 && ids.length === 0;
  const loadedMachines = new Set(projects.map((p) => p.machineId));
  const matched = projects.filter(
    (p) =>
      (machines.length === 0 || machines.includes(p.machineId)) &&
      (ids.length === 0 || ids.includes(p.projectId)),
  );
  const matchedIds = new Set(matched.map((p) => p.projectId));
  const unloadedMachines = allProjects ? new Set<string>() : new Set(machines.filter((m) => !loadedMachines.has(m)));
  const unloadedProjects = allProjects ? new Set<string>() : new Set(ids.filter((id) => !matchedIds.has(id)));
  return {
    allProjects,
    projects: new Set(matched.map((p) => `${p.machineId}/${p.projectId}`)),
    unloadedMachines: unloadedMachines.size > 0 ? unloadedMachines : undefined,
    unloadedProjects: unloadedProjects.size > 0 ? unloadedProjects : undefined,
    allAgents: named.length === 0,
    agents: new Set(named),
    ttlDays: longLived(client) ? 0 : 30,
    machineExec: client.spec?.machineExec ?? false,
  };
}

/** The grant spec a scope asks for, without its label. */
export function scopeSpec(scope: ScopeChoice): GrantSpec {
  const spec = create(GrantSpecSchema, { agents: scope.allAgents ? ["*"] : [...scope.agents].sort(), ttlDays: scope.ttlDays, machineExec: scope.machineExec ?? false });
  if (!scope.allProjects) {
    const pairs = [...scope.projects].map((key) => {
      const i = key.indexOf("/");
      return [key.slice(0, i), key.slice(i + 1)];
    });
    const mIds = new Set(pairs.map((p) => p[0]));
    const pIds = new Set(pairs.map((p) => p[1]));
    for (const m of scope.unloadedMachines ?? []) mIds.add(m);
    for (const p of scope.unloadedProjects ?? []) pIds.add(p);
    spec.machineIds = [...mIds].sort();
    spec.projectIds = [...pIds].sort();
  }
  return spec;
}

/** At least one project (or all) and one coding agent (or all). */
export function scopeComplete(scope: ScopeChoice): boolean {
  const hasProject =
    scope.allProjects ||
    scope.projects.size > 0 ||
    (scope.unloadedMachines?.size ?? 0) > 0 ||
    (scope.unloadedProjects?.size ?? 0) > 0;
  return hasProject && (scope.allAgents || scope.agents.size > 0);
}
