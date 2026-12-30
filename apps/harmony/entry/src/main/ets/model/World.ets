// What the owner's world is, as Watch tells it (the other apps' World): kept up to date by apply, read by the pages.

import { Client, GetStatusResponse, Machine, Project, WatchResponse } from '../core/gen/local';
import { RoomDelivery, RoomDeliveryState, RoomMessage } from '../core/gen/machine';
import { ListSessionsResponse, Session, SessionCursor, SessionStatus } from '../core/gen/session';
import { newestFirst, past } from '../core/replica';
import { t, turnFailed } from './Words';

function stamp(s: Session): number {
  return s.updatedAt === null ? 0 : s.updatedAt.seconds * 1000 + Math.floor(s.updatedAt.nanos / 1000000);
}

export class Groups {
  needsYou: Session[] = [];
  working: Session[] = [];
  recent: Session[] = [];
}

export class World {
  status: GetStatusResponse = new GetStatusResponse();
  machines: Machine[] = [];
  clients: Client[] = [];
  projects: Project[] = [];
  sessions: Map<string, Session> = new Map<string, Session>();
  /** The first message came. */
  watched: boolean = false;
  /** Where the sessions older than those held start; null when all are. */
  next: SessionCursor | null = null;

  /** Keeps one message: everything when it resets, else what it changed. */
  apply(r: WatchResponse): void {
    if (r.reset) {
      this.sessions = this.older(r);
      this.next = r.next;
      this.machines = [];
      this.clients = [];
      this.projects = [];
    }
    this.watched = true;
    if (r.status !== null) this.status = r.status;
    const gone = new Set<string>(r.removedMachineIds);
    const fresh = new Set<string>(r.machines.map((m: Machine) => m.machineId));
    this.machines = this.machines.filter((m: Machine) => !gone.has(m.machineId) && !fresh.has(m.machineId)).concat(r.machines);
    this.machines.sort((a: Machine, b: Machine) => a.machineName.toLowerCase() < b.machineName.toLowerCase() ? -1 : 1);
    const goneGrants = new Set<string>(r.removedGrantIds);
    const freshGrants = new Set<string>(r.clients.map((c: Client) => c.grantId));
    this.clients = this.clients.filter((c: Client) => !goneGrants.has(c.grantId) && !freshGrants.has(c.grantId)).concat(r.clients);
    const key = (p: Project): string => p.machineId + '/' + p.projectId;
    const goneProjects = new Set<string>(r.removedProjects.map((p) => p.machineId + '/' + p.projectId));
    const freshProjects = new Set<string>(r.projects.map(key));
    this.projects = this.projects.filter((p: Project) => !goneProjects.has(key(p)) && !freshProjects.has(key(p))).concat(r.projects);
    for (const s of r.sessions) this.sessions.set(s.sessionId, s);
    for (const id of r.deletedSessionIds) this.sessions.delete(id);
    if (gone.size > 0) {
      const drop: string[] = [];
      this.sessions.forEach((s: Session, sid: string) => {
        if (gone.has(s.machineId)) drop.push(sid);
      });
      for (const sid of drop) this.sessions.delete(sid);
    }
  }

  /**
   * The older sessions the owner had loaded, which a whole world's first page says nothing of: kept while its next page
   * would bring them (the Android app's keepOnReset), for the same owner and the machines there still are.
   */
  private older(r: WatchResponse): Map<string, Session> {
    const out = new Map<string, Session>();
    if (r.next === null || r.status === null || r.status.ownerId !== this.status.ownerId) return out;
    const machines = new Set<string>(r.machines.map((m: Machine) => m.machineId));
    this.sessions.forEach((s: Session, id: string) => {
      if (past(s, r.next) && machines.has(s.machineId)) out.set(id, s);
    });
    return out;
  }

  /** An older page of sessions; one that changed since it was asked for stays as it is now. */
  add(page: ListSessionsResponse): void {
    for (const s of page.sessions) {
      const held = this.sessions.get(s.sessionId);
      if (held === undefined || newestFirst(s, held) <= 0) this.sessions.set(s.sessionId, s);
    }
    this.next = page.next;
  }

  machineName(id: string): string {
    for (const m of this.machines) if (m.machineId === id) return m.machineName;
    return id.substring(0, 12);
  }

  /** A project as the owner knows it (工单 #50): the name they gave it, else its id. */
  projectTitle(machineId: string, projectId: string): string {
    for (const p of this.projects) {
      if (p.machineId === machineId && p.projectId === projectId && p.name.trim() !== '') return p.name.trim();
    }
    return projectId;
  }

  projectsOf(machineId: string): Project[] {
    return this.projects.filter((p: Project) => p.machineId === machineId);
  }

  /** The home page's three groups: waiting on the owner, at work, the rest; archived ones left out. Newest first. */
  groups(): Groups {
    const live: Session[] = [];
    this.sessions.forEach((s: Session) => {
      if (s.status !== SessionStatus.SESSION_STATUS_ARCHIVED) live.push(s);
    });
    live.sort((a: Session, b: Session) => stamp(b) - stamp(a));
    const g = new Groups();
    for (const s of live) {
      if (needsYou(s)) g.needsYou.push(s);
      else if (atWork(s)) g.working.push(s);
      else g.recent.push(s);
    }
    return g;
  }

  needsYouCount(): number {
    let n = 0;
    this.sessions.forEach((s: Session) => {
      if (s.status !== SessionStatus.SESSION_STATUS_ARCHIVED && needsYou(s)) n++;
    });
    return n;
  }

  /** The owner's personal agents: the kind the owner set, else told from the name (as the other apps). */
  personalAgents(): Client[] {
    const coding = new RegExp('\\b(dsh|deepseek|claude|codex|workbuddy|codebuddy|gemini|copilot|opencode|qwen|kimi|antigravity)\\b', 'i');
    const names = this.machines.map((m: Machine) => m.machineName.toLowerCase());
    const out = this.clients.filter((c: Client) => {
      if (c.revoked || c.herMachineId !== '') return false;
      if (c.category === 'personal') return true;
      if (c.category === 'local') return false;
      const label = c.label.trim();
      if (label.toLowerCase().startsWith('client@')) return false;
      const at = label.toLowerCase().lastIndexOf(' on ');
      if (at >= 0 && names.indexOf(label.substring(at + 4).toLowerCase()) >= 0) return false;
      return !coding.test(label);
    });
    out.sort((a: Client, b: Client) => {
      if (a.online !== b.online) return a.online ? -1 : 1;
      return clientName(a).toLowerCase() < clientName(b).toLowerCase() ? -1 : 1;
    });
    return out;
  }
}

export function clientName(c: Client): string {
  return c.label !== '' ? c.label : c.clientId;
}

export function needsYou(s: Session): boolean {
  return s.status === SessionStatus.SESSION_STATUS_WAITING_INPUT || turnFailed(s) ||
    (s.progress !== null && s.progress.pendingQuestion !== null);
}

export function atWork(s: Session): boolean {
  return s.status === SessionStatus.SESSION_STATUS_QUEUED || s.status === SessionStatus.SESSION_STATUS_PREPARING ||
    s.status === SessionStatus.SESSION_STATUS_RUNNING;
}

/** The owner's own message in a room (not the room's own notes). */
export function mine(m: RoomMessage): boolean {
  return m.from === 'owner' && !m.system;
}

export class Words2 {
  text: string = '';
  bad: boolean = false;
}

/** What became of the owner's message for a member, in words: never an older machine's raw reason (工单 #235). */
export function deliveryWords(d: RoomDelivery, name: string): Words2 {
  const w = new Words2();
  switch (d.state) {
    case RoomDeliveryState.ROOM_DELIVERY_STATE_SENT:
      if (d.untaken) {
        w.text = t(`${name} hasn't taken it for a day: it may not arrive`, `${name} 已一天没来取信，可能送不到`);
        w.bad = true;
      } else if (d.reminded) {
        w.text = t(`${name} has been quiet for two minutes`, `${name} 两分钟没动静`);
        w.bad = true;
      } else w.text = t(`Sent: waiting for ${name} to take it`, `已发出：等 ${name} 取信`);
      return w;
    case RoomDeliveryState.ROOM_DELIVERY_STATE_TAKEN:
      w.text = t(`${name} took it`, `${name} 已取信`);
      return w;
    case RoomDeliveryState.ROOM_DELIVERY_STATE_QUEUED:
      w.text = t(`Queued: ${name} is woken when its turn comes`, `排队中：轮到时叫醒 ${name}`);
      return w;
    case RoomDeliveryState.ROOM_DELIVERY_STATE_REPLIED:
      w.text = t(`${name} answered`, `${name} 已回复`);
      return w;
    default:
      w.bad = true;
      w.text = new RegExp('[\\u4e00-\\u9fff]').test(d.reason) ? d.reason : t(`Didn't reach ${name}: you can send it again later.`, `没送到 ${name}：可以稍后重发。`);
      return w;
  }
}

/** The owner's message reached nobody: it can be taken back (工单 #233). */
export function reachedNobody(m: RoomMessage): boolean {
  return mine(m) && m.deliveries.length > 0 && m.deliveries.every((d: RoomDelivery) =>
    d.state === RoomDeliveryState.ROOM_DELIVERY_STATE_FAILED || d.state === RoomDeliveryState.ROOM_DELIVERY_STATE_REFUSED);
}

export function resendable(m: RoomMessage): boolean {
  return mine(m) && m.deliveries.some((d: RoomDelivery) => d.state === RoomDeliveryState.ROOM_DELIVERY_STATE_FAILED);
}
