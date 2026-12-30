import type { Client, Device, GetStatusResponse, Machine, Project, Unreachable, WatchResponse } from "@aide/proto/local";
import { SessionLink, SessionStatus, type Session, type SessionCursor } from "@aide/proto/session";
import { dateOf, mergeSessions, relistedCursor, updatedDate } from "./sessions";
import { defaultStateLimits, livenessOf, sessionStateOf, type StateLimits } from "./states";

/**
 * What a screen knows of the owner's world, as aided's LocalService.Watch
 * pushes it (docs/state-sync.md): no screen polls. Sessions also hold the
 * older pages a list loaded.
 */
export type World = {
  /** undefined until the first message. */
  status?: GetStatusResponse;
  machines: Machine[];
  clients: Client[];
  devices: Device[];
  projects: Project[];
  sessions: Session[];
  /** The first message arrived. */
  loaded: boolean;
  /** Where older sessions start; undefined when there are none. */
  next?: SessionCursor;
  /** Moves when the counts of work changed: ask QueryWork again. */
  workVersion: number;
};

export const emptyWorld: World = { machines: [], clients: [], devices: [], projects: [], sessions: [], loaded: false, workVersion: 0 };

/** Replaces each item that changed (by key) where it was, adds new ones, and drops those removed; list itself when nothing changed. */
function upsert<T>(list: T[], changed: T[], removed: string[], key: (x: T) => string): T[] {
  if (changed.length === 0 && removed.length === 0) return list;
  const gone = new Set(removed);
  const out = list.filter((x) => !gone.has(key(x)));
  const at = new Map(out.map((x, i) => [key(x), i]));
  for (const c of changed) {
    const i = at.get(key(c));
    if (i === undefined) {
      at.set(key(c), out.length);
      out.push(c);
    } else out[i] = c;
  }
  return out;
}

const byName = (a: Machine, b: Machine) => a.machineName.localeCompare(b.machineName);
const byLabel = (a: Client, b: Client) => a.label.localeCompare(b.label);
const projectKey = (p: { machineId: string; projectId: string }) => `${p.machineId}/${p.projectId}`;

/** Whether a Watch reset belongs to the same signed-in world as before; false clears kept sessions. */
function sameWorldContext(prev: GetStatusResponse | undefined, cur: GetStatusResponse | undefined): boolean {
  if (!cur) return true;
  if ((!cur.initialized && !cur.machineOnly) || cur.signedOut || cur.removed) return false;
  if (!prev) return true;
  if (prev.ownerId !== cur.ownerId || prev.machineOnly !== cur.machineOnly) return false;
  if (cur.machineOnly && prev.localMachineId !== "" && cur.localMachineId !== "" && prev.localMachineId !== cur.localMachineId) return false;
  return true;
}

/** Whether s is strictly older than cursor c (so it belongs to an older page beyond the reset's first page). */
function olderThanCursor(s: Session, c: SessionCursor): boolean {
  const st = updatedDate(s).getTime();
  const ct = dateOf(c.updatedAt)?.getTime() ?? 0;
  return st < ct || (st === ct && s.sessionId < c.sessionId);
}

/** Drops ghost sessions deleted on reachable or removed machines while preserving older pages and offline machines' held sessions. */
function keepOnReset(held: Session[], m: WatchResponse): Session[] {
  if (held.length === 0) return held;
  const authoritativeMachines = m.machines.length > 0 || m.status?.relayConnected === true;
  const known = new Set(m.machines.map((x) => x.machineId));
  const reachable = new Set(m.machines.filter((x) => x.unreachable === "" && !x.syncing).map((x) => x.machineId));
  if (!authoritativeMachines && reachable.size === 0) return held;
  const listed = new Set(m.sessions.map((s) => s.sessionId));
  return held.filter((s) => {
    if (listed.has(s.sessionId)) return true;
    if (authoritativeMachines && !known.has(s.machineId)) return false;
    if (!reachable.has(s.machineId)) return true;
    return m.next !== undefined && olderThanCursor(s, m.next);
  });
}

/** The world with a Watch message applied (w itself when it changed nothing). */
export function applyWatch(w: World, m: WatchResponse): World {
  const sameContext = !m.reset || sameWorldContext(w.status, m.status);
  const base: World = m.reset
    ? {
        ...emptyWorld,
        sessions: sameContext ? keepOnReset(w.sessions, m) : [],
        next: sameContext ? w.next : undefined,
        loaded: w.loaded,
        status: sameContext ? w.status : m.status,
        workVersion: sameContext ? w.workVersion : 0,
      }
    : w;
  const goneMachines = m.removedMachineIds.length > 0 ? new Set(m.removedMachineIds) : undefined;
  const mergedSessions = mergeSessions(base.sessions, m.sessions, m.deletedSessionIds);
  const sessions = goneMachines ? mergedSessions.filter((s) => !goneMachines.has(s.machineId)) : mergedSessions;
  const next: World = {
    ...base,
    status: m.status ?? base.status,
    workVersion: m.workVersion ? Number(m.workVersion) : base.workVersion,
    machines: upsert(base.machines, m.machines, m.removedMachineIds, (x) => x.machineId),
    clients: upsert(base.clients, m.clients, m.removedGrantIds, (x) => x.grantId),
    devices: upsert(base.devices, m.devices, m.removedDeviceKeyIds, (x) => x.keyId),
    projects: upsert(base.projects, m.projects, m.removedProjects.map(projectKey), projectKey),
    sessions,
    loaded: true,
  };
  if (m.reset) next.next = w.loaded && sameContext ? relistedCursor(w.next, m.next) : m.next;
  if (next.machines !== base.machines) next.machines = [...next.machines].sort(byName);
  if (next.clients !== base.clients) next.clients = [...next.clients].sort(byLabel);
  const same = (Object.keys(next) as (keyof World)[]).every((k) => next[k] === w[k]);
  return same ? w : next;
}

/** The machines whose sessions and projects cannot be read now. */
export function unreachableMachines(machines: Machine[]): Unreachable[] {
  return machines.filter((m) => m.unreachable !== "").map((m) => ({ $typeName: "aide.local.v1.Unreachable", machineId: m.machineId, machineName: m.machineName, error: m.unreachable }) as Unreachable);
}

/**
 * Whether a session's state is known now: not when its machine cannot be
 * read (it may have finished, or asked something, meanwhile). Such a
 * session counts neither as in progress nor as needing the owner, and can
 * be neither interrupted, answered nor archived until it can be read again.
 */
export function stateKnown(s: Session, machines: Machine[], limits: StateLimits = defaultStateLimits, now: Date = new Date()): boolean {
  const m = machines.find((m) => m.machineId === s.machineId);
  if (!m) return true; // not listed yet
  if (m.unreachable !== "") return false;
  // Readable, but not heard from for the lost limit: this device lost the relay (docs/session-states.md §3).
  const link = sessionStateOf(s, livenessOf(m), limits, now).link;
  return link !== SessionLink.LOST && link !== SessionLink.CHECKING;
}

/** Those sessions as they show while their state is not known: one object each, so a list that has not changed says so. */
const unknown = new WeakMap<Session, Session>();

/**
 * The sessions as screens show them: one whose state is not known now
 * (stateKnown) has an unspecified status, which every check treats as
 * neither in progress, waiting nor failed, and which reads "State unknown".
 */
export function withKnownState(sessions: Session[], machines: Machine[], limits: StateLimits = defaultStateLimits, now: Date = new Date()): Session[] {
  if (!machines.some((m) => m.unreachable !== "" || m.heardAt !== undefined)) return sessions;
  return sessions.map((s) => {
    if (s.status === SessionStatus.ARCHIVED || stateKnown(s, machines, limits, now)) return s;
    if (!unknown.has(s)) unknown.set(s, { ...s, status: SessionStatus.UNSPECIFIED });
    return unknown.get(s)!;
  });
}
