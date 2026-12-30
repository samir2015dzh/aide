// What this device knows of the owner's world (PORT-SPEC §3.3, M12; aide-owner's replica): from the relay, the machines,
// agents and devices (WatchOwner on the control service, polled where the relay has no WatchOwner); from each online
// machine, through its tunnel, its sessions, projects and state (MachineService.Watch, resumed with its token). The
// screens (Watch) are assembled from it, and session changes are passed on as they come.

import { serverStream, unary, ServerStream } from "./connect";
import type { Crypto } from "./crypto";
import { Client as LocalClient, GrantSpec, Machine as LocalMachine, Project as LocalProject } from "./gen/local";
import { Project, WatchRequest, WatchResponse as MachineWatch, MachineStatus } from "./gen/machine";
import { ClientEntry, DeviceEntry, ListClientsRequest, ListClientsResponse, ListDevicesRequest, ListDevicesResponse,
  ListMachinesRequest, ListMachinesResponse, OwnerUpdate, WatchOwnerRequest } from "./gen/relay";
import { Grant } from "./gen/identity";
import { FailureKind, ListSessionsResponse, Session, SessionCursor, SessionStatus, SessionView } from "./gen/session";
import { Timestamp } from "./gen/wkt";
import { H2Client } from "./h2";
import { clientIdOf, fingerprint, RootChain, Signed, signedType, Trust } from "./identity";
import { RelayLink, sleep, within } from "./link";
import { ConnectError } from "./relay";

/** How many sessions of each machine are kept (keepSessions), besides the unsettled. */
export const KEEP_SESSIONS = 50;
const OWNER = "aide.relay.v1.OwnerControlService";
const MACHINE = "aide.machine.v1.MachineService";

/** Milliseconds since 1970 (0 for none). */
export function millis(t: Timestamp | null): number {
  return t === null ? 0 : t.seconds * 1000 + Math.floor(t.nanos / 1000000);
}

function compareTime(a: Timestamp | null, b: Timestamp | null): number {
  const x = a === null ? 0 : a.seconds;
  const y = b === null ? 0 : b.seconds;
  if (x !== y) return x < y ? -1 : 1;
  const p = a === null ? 0 : a.nanos;
  const q = b === null ? 0 : b.nanos;
  return p === q ? 0 : p < q ? -1 : 1;
}

function compareString(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

/** Sessions as lists page them: the newest first, ties by id, the greater first (machine.NewestFirst). */
export function newestFirst(a: Session, b: Session): number {
  const c = compareTime(b.updatedAt, a.updatedAt);
  return c !== 0 ? c : compareString(b.sessionId, a.sessionId);
}

/** Whether s comes after the cursor (machine.Past; always, without one). */
export function past(s: Session, c: SessionCursor | null): boolean {
  if (c === null) return true;
  const at = new Session();
  at.updatedAt = c.updatedAt;
  at.sessionId = c.sessionId;
  return newestFirst(at, s) < 0;
}

export function cursorAt(s: Session): SessionCursor {
  const c = new SessionCursor();
  c.updatedAt = s.updatedAt;
  c.sessionId = s.sessionId;
  return c;
}

/** Still going, or waiting on someone, or failed but not by an interrupt: always listed (machine.Unsettled). */
export function unsettled(s: Session): boolean {
  switch (s.status) {
    case SessionStatus.SESSION_STATUS_QUEUED:
    case SessionStatus.SESSION_STATUS_PREPARING:
    case SessionStatus.SESSION_STATUS_RUNNING:
    case SessionStatus.SESSION_STATUS_WAITING_INPUT:
    case SessionStatus.SESSION_STATUS_CRASHED:
      return true;
    case SessionStatus.SESSION_STATUS_ARCHIVED:
      return false;
  }
  const p = s.progress;
  const f = p === null ? null : p.lastFailure;
  return f !== null && f.kind !== FailureKind.FAILURE_KIND_INTERRUPTED;
}

/** Whether the session's id names the machine (ownsSession: "s_<prefix of the machine id>_…"). */
export function ownsSession(machineId: string, sessionId: string): boolean {
  const parts = sessionId.split("_");
  if (parts.length < 3 || parts[0] !== "s" || parts[1] === "") return false;
  const m = machineId.startsWith("m_") ? machineId.substring(2) : machineId;
  return m.startsWith(parts[1]);
}

/** Keeps s unless the one held is later (keepLater: by its last event, then its time). */
function keepLater(sessions: Map<string, Session>, s: Session): void {
  const old = sessions.get(s.sessionId);
  if (old !== undefined) {
    const eo = old.progress === null ? 0 : old.progress.lastEventSeq;
    const en = s.progress === null ? 0 : s.progress.lastEventSeq;
    if (eo > en || (eo === en && compareTime(old.updatedAt, s.updatedAt) > 0)) return;
  }
  sessions.set(s.sessionId, s);
}

/** Keeps the newest n and every unsettled one; whether any was dropped. */
function trimSessions(sessions: Map<string, Session>, n: number): boolean {
  if (sessions.size <= n) return false;
  const all: Session[] = [];
  sessions.forEach((s: Session) => { all.push(s); });
  all.sort(newestFirst);
  let dropped = false;
  for (let i = n; i < all.length; i++) {
    if (!unsettled(all[i])) {
      sessions.delete(all[i].sessionId);
      dropped = true;
    }
  }
  return dropped;
}

function localProject(machineId: string, p: Project): LocalProject {
  const l = new LocalProject();
  l.machineId = machineId;
  l.projectId = p.projectId;
  l.defaultBaseRef = p.defaultBaseRef;
  l.workspace = p.workspace;
  l.description = p.description;
  l.agents = p.agents;
  l.path = p.path;
  l.name = p.name;
  l.dshPreset = p.dshPreset;
  l.acpAutoAllow = p.acpAutoAllow;
  l.hasAntigravityIgnore = p.hasAntigravityIgnore;
  return l;
}

/** The hand-written envelope (identity.ts) of a generated one. */
export function signedOf(b: Uint8Array): Signed {
  return Signed.decode(b);
}

/** One machine as this device follows it. */
class Feed {
  sessions: Map<string, Session> = new Map<string, Session>();
  projects: LocalProject[] = [];
  status: MachineStatus | null = null;
  token: Uint8Array = new Uint8Array(0);
  heldAt: Timestamp | null = null;
  ready: boolean = false;
  more: boolean = false;
  following: boolean = false;
  gen: number = 0;
  stream: ServerStream | null = null;
  err: string = "";
}

/** A change for the screens: sessions as they changed, and whether the lists did. */
export class Change {
  sessions: Session[] = [];
  deleted: string[] = [];
  listsChanged: boolean = false;
}

export type ChangeListener = (c: Change) => void;

export class Replica {
  private c: Crypto;
  private link: RelayLink;
  private trust: Trust;
  private ownerId: string;
  private onChain: (chain: RootChain) => void;
  private running: boolean = false;
  private generation: number = 0;
  private ownerStream: ServerStream | null = null;
  machines: LocalMachine[] = [];
  clients: LocalClient[] = [];
  devices: DeviceEntry[] = [];
  /** Whether the relay has listed them since the start (else machines and clients are as last kept, offline). */
  listed: boolean = false;
  feeds: Map<string, Feed> = new Map<string, Feed>();
  private listeners: Set<ChangeListener> = new Set<ChangeListener>();
  private firstWaiters: (() => void)[] = [];

  constructor(c: Crypto, link: RelayLink, trust: Trust, ownerId: string, onChain: (chain: RootChain) => void) {
    this.c = c;
    this.link = link;
    this.trust = trust;
    this.ownerId = ownerId;
    this.onChain = onChain;
  }

  listen(l: ChangeListener): () => void {
    this.listeners.add(l);
    return () => {
      this.listeners.delete(l);
    };
  }

  private emit(ch: Change): void {
    this.listeners.forEach((l: ChangeListener) => { l(ch); });
  }

  private listsChanged(): void {
    const ch = new Change();
    ch.listsChanged = true;
    this.emit(ch);
  }

  /** Starts following (again): the relay's lists, then each online machine. */
  start(): void {
    if (this.running) return;
    this.running = true;
    this.generation++;
    void this.followOwner(this.generation);
    for (const m of this.machines) if (m.online) this.follow(m.machineId);
  }

  /** Stops following (Pause, or the connection gone): what is held stays for the screens. */
  stop(): void {
    if (!this.running) return;
    this.running = false;
    this.generation++;
    const s = this.ownerStream;
    this.ownerStream = null;
    if (s !== null) s.cancel();
    this.feeds.forEach((f: Feed) => {
      f.following = false;
      f.gen++;
      f.ready = false;
      const st = f.stream;
      f.stream = null;
      if (st !== null) st.cancel();
    });
    this.listsChanged();
  }

  /** Waits (up to ms) for the relay's lists and the online machines' first pages, for a first screen. */
  async settle(ms: number): Promise<void> {
    if (this.settled()) return;
    await new Promise<void>((done: () => void) => {
      const timer = setTimeout(done, ms);
      this.firstWaiters.push(() => {
        clearTimeout(timer);
        done();
      });
    });
  }

  private settled(): boolean {
    if (!this.listed) return false;
    for (const m of this.machines) {
      const f = this.feeds.get(m.machineId);
      if (m.online && (f === undefined || (!f.ready && f.err === ""))) return false;
    }
    return true;
  }

  private checkSettled(): void {
    if (this.firstWaiters.length === 0 || !this.settled()) return;
    const w = this.firstWaiters;
    this.firstWaiters = [];
    for (const x of w) x();
  }

  // ---- the relay's lists ----

  private async followOwner(gen: number): Promise<void> {
    while (this.running && this.generation === gen) {
      try {
        const h = await this.link.control();
        const st = await serverStream(h, "relay", OWNER, "WatchOwner", new WatchOwnerRequest().encode());
        if (!this.running || this.generation !== gen) {
          st.cancel();
          return;
        }
        this.ownerStream = st;
        for (;;) {
          const b = await st.next();
          if (b === null) break;
          if (!this.running || this.generation !== gen) {
            st.cancel();
            return;
          }
          await this.ownerUpdate(OwnerUpdate.decode(b));
        }
        await this.pollOnce(h);
      } catch (e) {
        if (e instanceof ConnectError && e.code === "unimplemented") {
          await this.pollOwner(gen);
          return;
        }
        if (this.running && this.generation === gen) this.link.forgetControl();
      }
      if (!this.running || this.generation !== gen) return;
      await sleep(2000);
    }
  }

  /** A relay without WatchOwner: its lists every 5 s (pollOwner). */
  private async pollOwner(gen: number): Promise<void> {
    while (this.running && this.generation === gen) {
      try {
        await this.pollOnce(await this.link.control());
      } catch (e) {
        if (this.running && this.generation === gen) this.link.forgetControl();
      }
      if (!this.running || this.generation !== gen) return;
      await sleep(5000);
    }
  }

  private async pollOnce(h: H2Client): Promise<void> {
    const u = new OwnerUpdate();
    u.machines = ListMachinesResponse.decode(await unary(h, "relay", OWNER, "ListMachines", new ListMachinesRequest().encode()));
    u.clients = ListClientsResponse.decode(await unary(h, "relay", OWNER, "ListClients", new ListClientsRequest().encode()));
    u.devices = ListDevicesResponse.decode(await unary(h, "relay", OWNER, "ListDevices", new ListDevicesRequest().encode()));
    await this.ownerUpdate(u);
  }

  async ownerUpdate(u: OwnerUpdate): Promise<void> {
    if (u.machines !== null) await this.setMachines(u.machines);
    if (u.clients !== null) this.clients = await this.clientsFrom(u.clients.clients);
    if (u.devices !== null) this.devices = u.devices.devices;
    this.listed = true;
    this.listsChanged();
    this.checkSettled();
  }

  /** The machines the relay listed whose certs the owner's root signs (machinesFrom); followed while online. */
  private async setMachines(res: ListMachinesResponse): Promise<void> {
    if (res.rootChain !== null) {
      try {
        const chain = RootChain.decode(res.rootChain.encode());
        if (await this.trust.acceptRootChain(chain)) this.onChain(this.trust.rootChain());
      } catch (e) {
        // a chain that does not agree is refused; the one held stays
      }
    }
    const known = new Map<string, LocalMachine>();
    for (const m of this.machines) known.set(m.machineId, m);
    const out: LocalMachine[] = [];
    const present = new Set<string>();
    for (const e of res.machines) {
      if (e.machineCert === null) continue;
      let id = "";
      let deviceKeyId = "";
      try {
        const nc = await this.trust.verifyMachineCert(signedOf(e.machineCert.encode()));
        id = nc.machineId;
        deviceKeyId = nc.deviceKeyId;
      } catch (err) {
        continue; // not trustworthy: never shown
      }
      present.add(id);
      const k = known.get(id);
      const m = new LocalMachine();
      m.machineId = id;
      m.machineName = e.name !== "" ? e.name : k !== undefined && k.machineName !== "" ? k.machineName : id;
      m.online = e.online;
      m.lastSeen = e.lastSeen;
      if (m.lastSeen === null && !e.online && k !== undefined) {
        if (k.online) {
          const now = new Timestamp();
          now.seconds = Math.floor(Date.now() / 1000);
          m.lastSeen = now;
        } else m.lastSeen = k.lastSeen;
      }
      m.version = e.version;
      m.deviceKeyId = deviceKeyId;
      out.push(m);
    }
    out.sort((a: LocalMachine, b: LocalMachine) => compareString(a.machineName, b.machineName));
    this.machines = out;
    const stale: string[] = [];
    this.feeds.forEach((_f: Feed, id: string) => {
      if (!present.has(id)) stale.push(id);
    });
    const removedSessions: string[] = [];
    for (const id of stale) {
      const f = this.feeds.get(id);
      if (f !== undefined) {
        f.sessions.forEach((_s: Session, sid: string) => {
          removedSessions.push(sid);
        });
      }
      this.unfollow(id);
      this.feeds.delete(id);
    }
    if (removedSessions.length > 0) {
      const ch = new Change();
      ch.deleted = removedSessions;
      this.emit(ch);
    }
    for (const m of out) {
      if (m.online && this.running) this.follow(m.machineId);
      else if (!m.online) this.unfollow(m.machineId);
    }
  }

  /** The agents whose grants this owner signed (clientsFrom): expired ones too, offline; the latest of each grant. */
  private async clientsFrom(entries: ClientEntry[]): Promise<LocalClient[]> {
    const byGrant = new Map<string, LocalClient>();
    const now = Date.now();
    for (const c of entries) {
      if (c.grant === null) continue;
      const s = signedOf(c.grant.encode());
      if (s.type !== signedType("aide.identity.v1.Grant")) continue;
      const g = Grant.decode(s.body);
      if (g.ownerId !== this.ownerId) continue;
      try {
        await this.trust.verifyGrant(s);
        if (g.clientId !== (await clientIdOf(this.c, g.clientPublicKey))) continue;
      } catch (e) {
        continue; // cryptographically invalid grant: hard reject
      }
      const skew = 5 * 60 * 1000;
      const expired = g.expiresAt === null || now - skew > millis(g.expiresAt) || (g.notBefore !== null && now + skew < millis(g.notBefore));
      const a = new LocalClient();
      a.clientId = g.clientId;
      a.grantId = g.grantId;
      a.label = g.clientLabel;
      const fp = await fingerprint(this.c, g.clientPublicKey);
      a.fingerprint = fp.substring(0, 4) + " " + fp.substring(4, 8);
      a.spec = specFromGrant(g);
      a.grantVersion = g.version;
      a.expiresAt = g.expiresAt;
      a.online = c.online && !expired;
      a.recent = c.recent && !expired;
      a.lastSeen = c.lastSeen;
      a.revoked = c.revoked;
      a.custodian = g.custodian;
      a.icon = g.clientIcon;
      a.image = g.clientImage;
      a.herMachineId = g.herMachineId;
      a.category = g.clientCategory;
      a.categoryMachineId = g.clientCategoryMachineId;
      a.mailable = c.mailable;
      if (c.machineIds.length > 0 && a.spec !== null) a.spec.machineIds = c.machineIds;
      const prev = byGrant.get(g.grantId);
      if (prev === undefined || prev.grantVersion < a.grantVersion) byGrant.set(g.grantId, a);
    }
    const out: LocalClient[] = [];
    byGrant.forEach((a: LocalClient) => { out.push(a); });
    out.sort((a: LocalClient, b: LocalClient) => compareString(a.label, b.label));
    return out;
  }

  // ---- each machine ----

  private feed(machineId: string): Feed {
    let f = this.feeds.get(machineId);
    if (f === undefined) {
      f = new Feed();
      this.feeds.set(machineId, f);
    }
    return f;
  }

  private follow(machineId: string): void {
    const f = this.feed(machineId);
    if (f.following) return;
    f.following = true;
    const fgen = ++f.gen;
    void this.followMachine(machineId, f, this.generation, fgen);
  }

  private unfollow(machineId: string): void {
    const f = this.feeds.get(machineId);
    if (f === undefined) return;
    f.following = false;
    f.gen++;
    f.ready = false;
    const st = f.stream;
    f.stream = null;
    if (st !== null) st.cancel();
  }

  /** Follows a machine's Watch, resumed with its token; tried again after 2 s, twice as long each time, up to 30 s. */
  private async followMachine(machineId: string, f: Feed, gen: number, feedGen: number): Promise<void> {
    let backoff = 2000;
    while (f.following && this.generation === gen && f.gen === feedGen) {
      try {
        const h = await this.link.machine(machineId);
        if (!f.following || this.generation !== gen || f.gen !== feedGen) return;
        const req = new WatchRequest();
        req.resumeToken = f.token;
        req.heldAt = f.heldAt;
        req.limit = KEEP_SESSIONS;
        req.view = SessionView.SESSION_VIEW_BASIC;
        const st = await serverStream(h, "machine", MACHINE, "Watch", req.encode());
        if (!f.following || this.generation !== gen || f.gen !== feedGen) {
          st.cancel();
          return;
        }
        f.stream = st;
        const first = await within(st.next(), 15000, "the machine's first page");
        if (!f.following || this.generation !== gen || f.gen !== feedGen) {
          st.cancel();
          return;
        }
        if (first === null) throw new Error("stopped at once");
        this.machineChanged(machineId, f, MachineWatch.decode(first));
        f.ready = true;
        f.err = "";
        backoff = 2000;
        this.listsChanged();
        this.checkSettled();
        for (;;) {
          const b = await st.next();
          if (b === null || !f.following || this.generation !== gen || f.gen !== feedGen) break;
          this.machineChanged(machineId, f, MachineWatch.decode(b));
        }
      } catch (e) {
        if (!f.following || this.generation !== gen || f.gen !== feedGen) return;
        f.err = e instanceof Error ? e.message : "unreachable";
        this.link.forget(machineId);
      }
      if (!f.following || this.generation !== gen || f.gen !== feedGen) return;
      f.ready = false;
      this.listsChanged();
      this.checkSettled();
      await sleep(backoff);
      backoff = Math.min(backoff * 2, 30000);
    }
  }

  /** Keeps what a machine's Watch sent (machineChanged) and passes its session changes on. */
  machineChanged(machineId: string, f: Feed, m: MachineWatch): void {
    f.token = m.resumeToken;
    f.heldAt = m.sentAt;
    const deleted = m.deletedSessionIds.slice();
    if (m.reset) {
      const held = f.sessions;
      f.sessions = new Map<string, Session>();
      f.more = m.next !== null;
      f.projects = [];
      for (const s of m.sessions) f.sessions.set(s.sessionId, s);
      held.forEach((s: Session, id: string) => {
        if (!f.sessions.has(id) && (m.next === null || !past(s, m.next))) deleted.push(id);
      });
    } else {
      for (const s of m.sessions) keepLater(f.sessions, s);
      for (const id of deleted) f.sessions.delete(id);
      f.more = trimSessions(f.sessions, KEEP_SESSIONS) || f.more;
    }
    for (const p of m.projects) {
      f.projects = f.projects.filter((x: LocalProject) => x.projectId !== p.projectId);
      f.projects.push(localProject(machineId, p));
    }
    for (const id of m.removedProjectIds) f.projects = f.projects.filter((x: LocalProject) => x.projectId !== id);
    const statusChanged = m.status !== null;
    if (m.status !== null) f.status = m.status;
    const ch = new Change();
    ch.sessions = m.sessions;
    ch.deleted = deleted;
    ch.listsChanged = statusChanged || m.projects.length > 0 || m.removedProjectIds.length > 0 || m.reset;
    if (ch.sessions.length > 0 || ch.deleted.length > 0 || ch.listsChanged) this.emit(ch);
  }

  /** A session a write returned (sessionWritten): the screens see it at once. */
  written(s: Session): void {
    for (const m of this.machines) {
      if (!ownsSession(m.machineId, s.sessionId)) continue;
      const f = this.feed(m.machineId);
      keepLater(f.sessions, s);
      const ch = new Change();
      ch.sessions = [s];
      this.emit(ch);
      return;
    }
  }

  /** Each online, followed machine's state (machineStatus). */
  withStatus(list: LocalMachine[]): void {
    for (const m of list) {
      const f = this.feeds.get(m.machineId);
      if (!m.online) {
        m.unreachable = "offline";
        m.syncing = false;
      } else if (f !== undefined && f.ready) {
        m.status = f.status;
        m.unreachable = "";
        m.syncing = false;
      } else if (f !== undefined && f.err !== "") {
        m.unreachable = f.err;
        m.syncing = false;
      } else {
        m.unreachable = "";
        m.syncing = true;
      }
    }
  }

  /** Every machine's projects, as last followed. */
  projects(): LocalProject[] {
    const out: LocalProject[] = [];
    for (const m of this.machines) {
      const f = this.feeds.get(m.machineId);
      if (f !== undefined) for (const p of f.projects) out.push(p);
    }
    return out;
  }

  /** The first page across the machines followed (onePage of their pages), and the sessions of those not followed now. */
  firstPage(): ListSessionsResponse {
    const all: Session[] = [];
    const held: Session[] = [];
    let more = false;
    this.feeds.forEach((f: Feed) => {
      if (f.ready) {
        f.sessions.forEach((s: Session) => { all.push(s); });
        more = more || f.more;
      } else f.sessions.forEach((s: Session) => { held.push(s); });
    });
    const out = onePage(all, null, more);
    for (const s of held) out.sessions.push(s);
    return out;
  }
}

/** One page of the machines' pages, the newest KEEP_SESSIONS of them (onePage): the first also has the unsettled ones past it. */
export function onePage(all: Session[], before: SessionCursor | null, more: boolean): ListSessionsResponse {
  all.sort(newestFirst);
  const out = new ListSessionsResponse();
  const rest: Session[] = [];
  for (const s of all) {
    if (!past(s, before)) continue;
    if (out.sessions.length < KEEP_SESSIONS) out.sessions.push(s);
    else {
      more = true;
      if (before === null && unsettled(s)) rest.push(s);
    }
  }
  if (more && out.sessions.length > 0) out.next = cursorAt(out.sessions[out.sessions.length - 1]);
  for (const s of rest) out.sessions.push(s);
  return out;
}

/** The grant's terms as the screens show them (specFromGrant): its days to live rounded, 0 for none. */
export function specFromGrant(g: Grant): GrantSpec {
  const s = new GrantSpec();
  s.label = g.clientLabel;
  s.machineIds = g.machineIds;
  s.projectIds = g.projectIds;
  s.agents = g.agents;
  s.taskVisibility = g.taskVisibility;
  s.maxConcurrentSessions = g.maxConcurrentSessions;
  s.machineExec = g.machineExec;
  const noExpiry = 253402300799; // 9999-12-31T23:59:59Z
  if (g.expiresAt !== null && g.notBefore !== null && g.expiresAt.seconds !== noExpiry) {
    s.ttlDays = Math.floor((g.expiresAt.seconds - g.notBefore.seconds) / 3600 / 24 + 0.5);
  }
  return s;
}
