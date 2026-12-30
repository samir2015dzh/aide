// The owner role as the app calls it (PORT-SPEC §3.2, M11 and M13): the fifteen LocalService methods the phone app
// uses, with the same messages (src/gen/local), in process. The platform (storage, the device key, HTTP, WebSocket,
// cryptography) comes in through Platform: HarmonyOS's in the app, Node's in the tests.

import { ProtoReader, ProtoWriter, WIRE_BYTES, WIRE_VARINT } from "./bytes";
import { serverStream, unary, ServerStream } from "./connect";
import type { DeviceKey, TlsCrypto } from "./crypto";
import { AnswerQuestionRequest, AnswerQuestionResponse, Client as LocalClient, Device, GetLoginResponse, GetStatusResponse,
  InterruptSessionRequest, ListRoomMessagesRequest, LogInRequest, LogInResponse as LocalLogInResponse, Machine as LocalMachine,
  OpenDirectRoomRequest, OpenDirectRoomResponse, PostRoomMessageRequest, Project as LocalProject, ProjectRef, RoomMessageRef,
  SendMessageRequest, SessionResponse, SetupRequest, SetupResponse, StartSessionRequest, StreamSessionEventsRequest,
  WatchResponse } from "./gen/local";
import { DeleteRoomMessageRequest, DeleteRoomMessageResponse, ListRoomMessagesRequest as MachineListMessages, ListRoomMessagesResponse,
  ListRoomsRequest, ListRoomsResponse, OpenDirectRoomRequest as MachineOpenRoom, PostRoomMessageRequest as MachinePost, Room,
  RoomMessage } from "./gen/machine";
import { GetInfoRequest, GetInfoResponse, GetLoginRequest, GetLoginResponse as RelayGetLogin } from "./gen/relay";
import { AnswerQuestionRequest as SessionAnswer, InterruptSessionRequest as SessionInterrupt, ListSessionsRequest,
  ListSessionsResponse, MarkSessionSeenRequest,
  SendMessageRequest as SessionSend, SendMessageResponse, Session, SessionCursor, SessionEvent, SessionView, StartSessionResponse,
  StreamEventsRequest } from "./gen/session";
import { H2Client } from "./h2";
import { fingerprint, RootChain, Signed, signEraseAck, Trust } from "./identity";
import { RelayLink, within } from "./link";
import type { LinkEvents } from "./link";
import { connectUnary, ConnectError, Identity, logIn, serverUrl } from "./relay";
import type { Http, WsDialer } from "./relay";
import { Change, KEEP_SESSIONS, millis, onePage, ownsSession, Replica } from "./replica";

/** Where the owner role keeps what it must remember (the app's sandbox). */
export interface Store {
  get(key: string): Promise<Uint8Array | null>;
  set(key: string, value: Uint8Array): Promise<void>;
  remove(key: string): Promise<void>;
}

/** This device's key: made once at log in, kept by the platform (HUKS on HarmonyOS), never leaving it. */
export interface KeyStore {
  load(): Promise<DeviceKey | null>;
  create(): Promise<DeviceKey>;
  remove(): Promise<void>;
}

export interface Platform {
  crypto(): TlsCrypto;
  http(): Http;
  ws(): WsDialer;
  store(): Store;
  keys(): KeyStore;
  /** The device's name as people know it ("Mate 60"), and its platform ("harmonyos"). */
  label(): string;
  platformName(): string;
  version(): string;
}

/** A stream the app reads (Watch, StreamSessionEvents): cancel() ends it; done settles when it has ended. */
export class Streaming {
  done: Promise<void>;
  private stop: () => void;

  constructor(done: Promise<void>, stop: () => void) {
    this.done = done;
    this.stop = stop;
  }

  cancel(): void {
    this.stop();
  }
}

const K_IDENTITY = "identity";
const K_KEPT = "kept_lists";
const SESSION = "aide.session.v1.SessionService";
const ADMIN = "aide.machine.v1.MachineAdminService";
const PUBLIC = "aide.relay.v1.RelayPublicService";
const OWNER = "aide.relay.v1.OwnerControlService";
const SHADOW_PREFIX = "room_shadow_";

function encodeIdentity(id: Identity, signedOut: boolean): Uint8Array {
  return new ProtoWriter().string(1, id.ownerId).string(2, id.relayUrl).string(3, id.account)
    .message(4, id.rootChain.encode()).message(5, id.deviceCert.encode()).bool(6, signedOut).finish();
}

class Kept {
  id: Identity = new Identity();
  signedOut: boolean = false;
}

function decodeIdentity(b: Uint8Array): Kept {
  const k = new Kept();
  const r = new ProtoReader(b);
  while (r.next()) {
    if (r.wire === WIRE_BYTES && r.field === 1) k.id.ownerId = r.string();
    else if (r.wire === WIRE_BYTES && r.field === 2) k.id.relayUrl = r.string();
    else if (r.wire === WIRE_BYTES && r.field === 3) k.id.account = r.string();
    else if (r.wire === WIRE_BYTES && r.field === 4) k.id.rootChain = RootChain.decode(r.bytes());
    else if (r.wire === WIRE_BYTES && r.field === 5) k.id.deviceCert = Signed.decode(r.bytes());
    else if (r.wire === WIRE_VARINT && r.field === 6) k.signedOut = r.varint() !== 0;
    else r.skip();
  }
  return k;
}

function hostOf(url: string): string {
  return url.replace(/^[a-z]+:\/\//, "").split("/")[0];
}

/** A message's bytes, for comparing what a screen was sent with what it would be sent now. */
function same(a: Uint8Array | undefined, b: Uint8Array): boolean {
  if (a === undefined || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

/** What one screen was last sent (screens.go shown): each list by key, as bytes. */
class Shown {
  status: Uint8Array | null = null;
  machines: Map<string, Uint8Array> = new Map<string, Uint8Array>();
  clients: Map<string, Uint8Array> = new Map<string, Uint8Array>();
  devices: Map<string, Uint8Array> = new Map<string, Uint8Array>();
  projects: Map<string, Uint8Array> = new Map<string, Uint8Array>();
}

/** The keys of the list that are new or changed (into changed) and those gone, keeping now as last sent. */
function diffList(kept: Map<string, Uint8Array>, keys: string[], bytes: Uint8Array[], changed: number[], removed: string[]): void {
  const next = new Map<string, Uint8Array>();
  for (let i = 0; i < keys.length; i++) {
    next.set(keys[i], bytes[i]);
    if (!same(kept.get(keys[i]), bytes[i])) changed.push(i);
  }
  kept.forEach((v: Uint8Array, k: string) => {
    if (!next.has(k)) removed.push(k);
  });
  kept.clear();
  next.forEach((v: Uint8Array, k: string) => { kept.set(k, v); });
}

/** The owner role on this device. */
export class Owner {
  private p: Platform;
  private key: DeviceKey | null = null;
  private id: Identity | null = null;
  private trust: Trust | null = null;
  private link: RelayLink | null = null;
  private rep: Replica | null = null;
  private signedOut: boolean = false;
  private removed: boolean = false;
  private deviceKeyId: string = "";
  private keptMachines: LocalMachine[] = [];
  private keptClients: LocalClient[] = [];
  private screens: Set<() => void> = new Set<() => void>();
  private paused: boolean = false;
  private repGen: number = 0;
  private keepGen: number = 0;

  constructor(p: Platform) {
    this.p = p;
  }

  /** Reads what was kept and, when set up, connects (aided's start). */
  async start(): Promise<void> {
    const b = await this.p.store().get(K_IDENTITY);
    if (b === null) return;
    const k = decodeIdentity(b);
    const key = await this.p.keys().load();
    if (key === null) return; // the key is gone: not set up
    const kept = await this.p.store().get(K_KEPT);
    if (kept !== null) {
      const w = WatchResponse.decode(kept);
      this.keptMachines = w.machines;
      this.keptClients = w.clients;
    }
    this.signedOut = k.signedOut;
    await this.begin(key, k.id);
  }

  private async begin(key: DeviceKey, id: Identity): Promise<void> {
    const c = this.p.crypto();
    const trust = new Trust(c, id.ownerId);
    await trust.acceptRootChain(id.rootChain);
    this.key = key;
    this.id = id;
    this.trust = trust;
    this.deviceKeyId = await fingerprint(c, key.spki());
    this.repGen++;
    const link = new RelayLink(c, this.p.ws(), key, id, trust, new OwnerLinkEvents(this));
    this.link = link;
    this.rep = new Replica(c, link, trust, id.ownerId, (chain: RootChain) => { void this.chainChanged(chain); });
    this.rep.listen((ch: Change) => { this.changed(ch); });
    if (!this.signedOut) {
      void link.run();
      this.warm();
    }
    this.kick();
  }

  private warm(): void {
    const ids: string[] = [];
    for (const m of this.keptMachines) if (m.online) ids.push(m.machineId);
    if (this.link !== null) this.link.warm(ids);
  }

  linkChainChanged(chain: RootChain): void {
    void this.chainChanged(chain);
  }

  private async chainChanged(chain: RootChain): Promise<void> {
    if (this.id === null) return;
    this.id.rootChain = chain;
    await this.save();
  }

  private async save(): Promise<void> {
    if (this.id !== null) await this.p.store().set(K_IDENTITY, encodeIdentity(this.id, this.signedOut));
  }

  // ---- what the link says ----

  linkConnected(): void {
    this.removed = false;
    if (!this.paused && this.rep !== null) this.rep.start();
    this.kick();
  }

  linkDisconnected(): void {
    if (this.rep !== null) this.rep.stop();
    this.kick();
  }

  /** The relay refused this device (checkRemoved): checks GetInfo for removal or a verified EraseOrder. */
  async linkRefused(e: Error): Promise<void> {
    const id = this.id;
    const key = this.key;
    const trust = this.trust;
    const deviceKeyId = this.deviceKeyId;
    if (id === null) return;
    let info: GetInfoResponse | null = null;
    try {
      const req = new GetInfoRequest();
      req.ownerId = id.ownerId;
      info = GetInfoResponse.decode(await connectUnary(this.p.http(), id.relayUrl, PUBLIC, "GetInfo", req.encode()));
    } catch (err) {
      // Relay unreachable: if admission explicitly said signed out, mark removed and stop reconnecting.
      if (e.message.indexOf("this device was signed out") >= 0 && this.id === id) {
        this.removed = true;
        if (this.link !== null) this.link.stop();
        this.kick();
      }
      return;
    }
    if (this.id !== id) return;
    if (info.rootChain !== null && trust !== null) {
      try {
        const chain = RootChain.decode(info.rootChain.encode());
        if (await trust.acceptRootChain(chain)) await this.chainChanged(trust.rootChain());
      } catch (err) {
        // ignore invalid chain
      }
    }
    if (info.eraseOrder !== null && trust !== null) {
      try {
        const order = await trust.verifyEraseOrder(Signed.decode(info.eraseOrder.encode()));
        if (key !== null && deviceKeyId !== "") {
          try {
            const ack = await signEraseAck(this.p.crypto(), key, order.eraseId, deviceKeyId, id.deviceCert);
            const body = new ProtoWriter().message(1, ack.encode()).finish();
            await connectUnary(this.p.http(), id.relayUrl, PUBLIC, "AckErase", body);
          } catch (ackErr) {
            // best-effort ack: still erase local state
          }
        }
        await this.leave();
        return;
      } catch (verifyErr) {
        // invalid erase order: ignore
      }
    }
    const removed = e.message.indexOf("this device was signed out") >= 0 || info.ownerId !== id.ownerId;
    if (this.id !== id) return;
    this.removed = removed;
    if (removed && this.link !== null) this.link.stop();
    this.kick();
  }

  // ---- lifecycle (the app's foreground and background, the network) ----

  /** In the background: the connection is kept, the replica stops following (Pause). */
  pause(): void {
    this.paused = true;
    if (this.rep !== null) this.rep.stop();
  }

  /** Back in the foreground (Resume): the kept connection or a new one, whichever answers first; following again. */
  async resume(): Promise<void> {
    this.paused = false;
    if (this.link === null || this.signedOut || this.removed) return;
    await this.link.resume();
    if (!this.paused && !this.signedOut && !this.removed && this.link !== null && this.link.connected() && this.rep !== null) this.rep.start();
  }

  async networkChanged(): Promise<void> {
    if (this.link !== null && !this.signedOut && !this.removed) await this.link.networkChanged();
  }

  /** Stops everything (the app quitting): the connection, the replica, the screens. */
  close(): void {
    if (this.rep !== null) this.rep.stop();
    if (this.link !== null) this.link.stop();
  }

  /** Signs out on this device without deleting its device key so signing back in reuses it without leaving a ghost device. */
  async signOut(): Promise<void> {
    this.requireInit();
    this.keepGen++;
    this.repGen++;
    const oldRep = this.rep;
    const oldLink = this.link;
    this.rep = null;
    this.link = null;
    if (oldRep !== null) oldRep.stop();
    if (oldLink !== null) oldLink.stop();
    this.signedOut = true;
    await this.save();
    this.kick();
  }

  /** Signs back in using the kept device key; detects if the device was removed or erased meanwhile. */
  async signIn(): Promise<void> {
    const id = this.id;
    const key = this.key;
    if (id === null || key === null) throw new ConnectError("failed_precondition", "Aide is not set up yet", "not_set_up");
    if (!this.signedOut) return;
    let info: GetInfoResponse;
    try {
      const req = new GetInfoRequest();
      req.ownerId = id.ownerId;
      info = GetInfoResponse.decode(await within(connectUnary(this.p.http(), id.relayUrl, PUBLIC, "GetInfo", req.encode()), 15000, "the server"));
    } catch (e) {
      throw new ConnectError("unavailable", `relay unreachable (${hostOf(id.relayUrl)}): ${e instanceof Error ? e.message : "no answer"}`, "no_relay");
    }
    if (info.rootChain !== null && this.trust !== null) {
      try {
        const chain = RootChain.decode(info.rootChain.encode());
        if (await this.trust.acceptRootChain(chain)) id.rootChain = this.trust.rootChain();
      } catch (err) {
        // ignore invalid chain
      }
    }
    if (info.eraseOrder !== null && this.trust !== null) {
      try {
        const order = await this.trust.verifyEraseOrder(Signed.decode(info.eraseOrder.encode()));
        if (this.deviceKeyId !== "") {
          try {
            const ack = await signEraseAck(this.p.crypto(), key, order.eraseId, this.deviceKeyId, id.deviceCert);
            const body = new ProtoWriter().message(1, ack.encode()).finish();
            await connectUnary(this.p.http(), id.relayUrl, PUBLIC, "AckErase", body);
          } catch (ackErr) {
            // best-effort ack
          }
        }
        await this.leave();
        return;
      } catch (verifyErr) {
        // ignore invalid erase order
      }
    }
    const removed = info.ownerId !== id.ownerId;
    this.signedOut = false;
    this.removed = removed;
    await this.save();
    if (removed) {
      this.repGen++;
      this.kick();
      return;
    }
    await this.begin(key, id);
  }

  /** Forgets this device's identity and key so the user can sign in again. */
  async leave(): Promise<void> {
    this.keepGen++;
    this.repGen++;
    const oldRep = this.rep;
    const oldLink = this.link;
    this.rep = null;
    this.link = null;
    if (oldRep !== null) oldRep.stop();
    if (oldLink !== null) oldLink.stop();
    this.trust = null;
    this.key = null;
    this.id = null;
    this.deviceKeyId = "";
    this.signedOut = false;
    this.removed = false;
    this.keptMachines = [];
    this.keptClients = [];
    await this.keepDone;
    await this.p.store().remove(K_IDENTITY);
    await this.p.store().remove(K_KEPT);
    await this.p.keys().remove();
    this.kick();
  }

  // ---- GetStatus, LogIn, Setup, GetLogin ----

  getStatus(): GetStatusResponse {
    const st = new GetStatusResponse();
    st.version = this.p.version();
    const id = this.id;
    if (id === null) return st;
    st.initialized = true;
    st.ownerId = id.ownerId;
    st.relayUrl = id.relayUrl;
    st.relayConnected = this.link !== null && this.link.connected();
    st.deviceKeyId = this.deviceKeyId;
    st.removed = this.removed;
    st.signedOut = this.signedOut;
    st.account = id.account;
    return st;
  }

  private requireInit(): Identity {
    const id = this.id;
    if (id === null) throw new ConnectError("failed_precondition", "Aide is not set up yet", "not_set_up");
    if (this.signedOut) throw new ConnectError("failed_precondition", "this account is signed out on this device; sign in again", "signed_out");
    return id;
  }

  /** The relay answers at this address (checkRelay): its public info, within 15 s. */
  private async checkRelay(base: string): Promise<void> {
    try {
      await within(connectUnary(this.p.http(), base, PUBLIC, "GetInfo", new GetInfoRequest().encode()), 15000, "the server");
    } catch (e) {
      throw new ConnectError("unavailable", `relay unreachable (${hostOf(base)}): ${e instanceof Error ? e.message : "no answer"}`);
    }
  }

  private async join(server: string, account: string, password: string, label: string, platform: string, setupCode: string): Promise<string> {
    if (this.id !== null && !this.signedOut && !this.removed) throw new ConnectError("already_exists", "this device is already set up");
    const base = serverUrl(server);
    await this.checkRelay(base);
    const keys = this.p.keys();
    const key = await keys.create();
    const id = await logIn(this.p.crypto(), this.p.http(), base, key, account, password,
      label !== "" ? label : this.p.label(), platform !== "" ? platform : this.p.platformName(), setupCode);
    this.keepGen++;
    const oldRep = this.rep;
    const oldLink = this.link;
    this.rep = null;
    this.link = null;
    if (oldRep !== null) oldRep.stop();
    if (oldLink !== null) oldLink.stop();
    await this.keepDone;
    this.signedOut = false;
    this.removed = false;
    this.keptMachines = [];
    this.keptClients = [];
    this.id = id;
    await this.save();
    await this.p.store().remove(K_KEPT);
    await this.begin(key, id);
    return id.ownerId;
  }

  async logIn(req: LogInRequest): Promise<LocalLogInResponse> {
    const out = new LocalLogInResponse();
    out.ownerId = await this.join(req.relayUrl, req.account, req.password, req.label, req.platform, "");
    return out;
  }

  async setup(req: SetupRequest): Promise<SetupResponse> {
    if (req.setupCode === "") throw new ConnectError("invalid_argument", "a setup code is needed");
    const out = new SetupResponse();
    out.ownerId = await this.join(req.relayUrl, req.account, req.password, req.label, req.platform, req.setupCode);
    return out;
  }

  private async control(): Promise<H2Client> {
    this.requireInit();
    const link = this.link;
    if (link === null) throw new ConnectError("failed_precondition", "Aide is not set up yet", "not_set_up");
    try {
      return await link.control();
    } catch (e) {
      throw e instanceof ConnectError ? e : new ConnectError("unavailable", "relay unreachable: " + (e instanceof Error ? e.message : ""), "no_relay");
    }
  }

  async getLogin(): Promise<GetLoginResponse> {
    const id = this.requireInit();
    const res = RelayGetLogin.decode(await unary(await this.control(), "relay", OWNER, "GetLogin", new GetLoginRequest().encode()));
    if (res.account !== "" && res.account !== id.account) {
      id.account = res.account;
      await this.save();
      this.kick();
    }
    const out = new GetLoginResponse();
    out.account = res.account;
    out.server = id.relayUrl.replace(/^https:\/\//, "");
    out.convert = res.convert;
    out.off = res.off;
    return out;
  }

  // ---- machines and the calls to them ----

  /** The machines as a screen shows them: as the relay lists them, or as it last did (offline) while it cannot. */
  private machines(): LocalMachine[] {
    const rep = this.rep;
    const src = rep !== null && rep.listed ? rep.machines : this.keptMachines;
    const out: LocalMachine[] = [];
    for (const m of src) {
      const x = LocalMachine.decode(m.encode());
      if (rep === null || !rep.listed) x.online = false;
      out.push(x);
    }
    if (rep !== null) rep.withStatus(out);
    return out;
  }

  private clients(): LocalClient[] {
    const rep = this.rep;
    return rep !== null && rep.listed ? rep.clients : this.keptClients;
  }

  private async ensureListed(): Promise<void> {
    const rep = this.rep;
    if (rep !== null && !rep.listed) await rep.settle(2000);
  }

  private async findMachine(idOrName: string): Promise<LocalMachine> {
    for (const m of this.machines()) if (m.machineId === idOrName || m.machineName === idOrName) return m;
    await this.ensureListed();
    for (const m of this.machines()) if (m.machineId === idOrName || m.machineName === idOrName) return m;
    throw new ConnectError("not_found", `no machine "${idOrName}"`);
  }

  private async tunnel(m: LocalMachine): Promise<H2Client> {
    const link = this.link;
    if (link === null) throw new ConnectError("failed_precondition", "Aide is not set up yet", "not_set_up");
    try {
      return await link.machine(m.machineId);
    } catch (e) {
      throw new ConnectError("unavailable", `${m.machineName} is unreachable: ${e instanceof Error ? e.message : ""}`);
    }
  }

  /** A unary call to a machine; a broken tunnel is dropped, for the next call to open another. */
  private async call(m: LocalMachine, service: string, method: string, body: Uint8Array): Promise<Uint8Array> {
    const h = await this.tunnel(m);
    try {
      return await unary(h, "machine", service, method, body);
    } catch (e) {
      if (!(e instanceof ConnectError) && this.link !== null) this.link.forget(m.machineId);
      throw e instanceof Error ? e : new Error("the call failed");
    }
  }

  /** The machine a session is on, by its id (sessionMachine). */
  private async sessionMachine(sessionId: string): Promise<LocalMachine> {
    this.requireInit();
    const parts = sessionId.split("_");
    if (parts.length < 3 || parts[0] !== "s") throw new ConnectError("invalid_argument", "bad session id", "bad_session_id");
    for (const m of this.machines()) if (ownsSession(m.machineId, sessionId)) return m;
    await this.ensureListed();
    for (const m of this.machines()) if (ownsSession(m.machineId, sessionId)) return m;
    throw new ConnectError("not_found", "no machine owns this session", "session_no_machine");
  }

  private written(s: Session | null): SessionResponse {
    const out = new SessionResponse();
    out.session = s;
    if (s !== null && this.rep !== null) this.rep.written(s);
    return out;
  }

  // ---- sessions ----

  streamSessionEvents(req: StreamSessionEventsRequest, onEvent: (e: SessionEvent) => void): Streaming {
    let st: ServerStream | null = null;
    let stopped = false;
    const run = async (): Promise<void> => {
      const m = await this.sessionMachine(req.sessionId);
      if (stopped) return;
      const ask = new StreamEventsRequest();
      ask.sessionId = req.sessionId;
      ask.afterSeq = req.afterSeq;
      ask.follow = req.follow;
      ask.partial = req.partial;
      ask.view = req.view;
      const h = await this.tunnel(m);
      if (stopped) return;
      st = await serverStream(h, "machine", SESSION, "StreamEvents", ask.encode());
      if (stopped) {
        st.cancel();
        return;
      }
      for (;;) {
        const b = await st.next();
        if (b === null) return;
        onEvent(SessionEvent.decode(b));
      }
    };
    const done = run().catch((e: Error) => {
      if (!stopped) throw e;
    });
    return new Streaming(done, () => {
      stopped = true;
      if (st !== null) st.cancel();
    });
  }

  /** The sessions before a cursor, a page across the machines online now (listSessions); it fails only when none answers. */
  async listOlderSessions(before: SessionCursor): Promise<ListSessionsResponse> {
    this.requireInit();
    await this.ensureListed();
    const ask = new ListSessionsRequest();
    ask.limit = KEEP_SESSIONS;
    ask.before = before;
    ask.view = SessionView.SESSION_VIEW_BASIC;
    const all: Session[] = [];
    let more = false;
    let answered = 0;
    let failure: Error | null = null;
    const page = async (m: LocalMachine): Promise<void> => {
      try {
        const res = ListSessionsResponse.decode(await this.call(m, SESSION, "ListSessions", ask.encode()));
        for (const s of res.sessions) all.push(s);
        more = more || res.next !== null;
        answered++;
      } catch (e) {
        failure = e instanceof Error ? e : new Error("the call failed");
      }
    };
    await Promise.all(this.machines().filter((m: LocalMachine) => m.online).map(page));
    if (answered === 0 && failure !== null) throw failure as Error;
    return onePage(all, before, more);
  }

  async markSessionSeen(req: MarkSessionSeenRequest): Promise<SessionResponse> {
    const m = await this.sessionMachine(req.sessionId);
    return this.written(Session.decode(await this.call(m, SESSION, "MarkSessionSeen", req.encode())));
  }

  async sendMessage(req: SendMessageRequest): Promise<SessionResponse> {
    const m = await this.sessionMachine(req.sessionId);
    const ask = new SessionSend();
    ask.sessionId = req.sessionId;
    ask.text = req.text;
    ask.attachments = req.attachments;
    ask.clientMessageId = req.clientMessageId;
    ask.clientSeq = req.clientSeq;
    ask.mode = req.mode;
    return this.written(SendMessageResponse.decode(await this.call(m, SESSION, "SendMessage", ask.encode())).session);
  }

  async answerQuestion(req: AnswerQuestionRequest): Promise<AnswerQuestionResponse> {
    const m = await this.sessionMachine(req.sessionId);
    const ask = new SessionAnswer();
    ask.sessionId = req.sessionId;
    ask.questionId = req.questionId;
    ask.answers = req.answers;
    ask.decline = req.decline;
    const s = this.written(Session.decode(await this.call(m, SESSION, "AnswerQuestion", ask.encode()))).session;
    const out = new AnswerQuestionResponse();
    out.session = s;
    return out;
  }

  async interruptSession(req: InterruptSessionRequest): Promise<SessionResponse> {
    const m = await this.sessionMachine(req.sessionId);
    const ask = new SessionInterrupt();
    ask.sessionId = req.sessionId;
    return this.written(Session.decode(await this.call(m, SESSION, "InterruptSession", ask.encode())));
  }

  async startSession(req: StartSessionRequest): Promise<SessionResponse> {
    this.requireInit();
    if (req.session === null) throw new ConnectError("invalid_argument", "no session to start");
    const m = await this.findMachine(req.machineId);
    return this.written(StartSessionResponse.decode(await this.call(m, SESSION, "StartSession", req.session.encode())).session);
  }

  // ---- direct rooms with personal agents ----

  async openDirectRoom(req: OpenDirectRoomRequest): Promise<OpenDirectRoomResponse> {
    this.requireInit();
    await this.ensureListed();
    const machines = this.machines().filter((m: LocalMachine) => m.online);
    machines.sort((a: LocalMachine, b: LocalMachine) => (a.machineName < b.machineName ? -1 : a.machineName > b.machineName ? 1 : 0));
    let host: LocalMachine | null = null;
    let best: Room | null = null;
    for (const m of machines) {
      let rooms: ListRoomsResponse;
      try {
        rooms = ListRoomsResponse.decode(await this.call(m, ADMIN, "ListRooms", new ListRoomsRequest().encode()));
      } catch (e) {
        continue; // an older machine, or out of reach now
      }
      for (const r of rooms.rooms) {
        if (!r.direct || r.shadow || r.archived || r.members.length !== 1 || r.members[0].address !== req.clientId) continue;
        if (best === null || millis(r.updatedAt) > millis(best.updatedAt)) best = r;
      }
      if (host === null) host = m;
    }
    const out = new OpenDirectRoomResponse();
    if (best !== null) {
      out.room = best;
      return out;
    }
    if (host === null) {
      throw new ConnectError("unavailable", "no machine of yours is online to keep the conversation: start Aide on one", "no_host_online");
    }
    const ask = new MachineOpenRoom();
    ask.clientId = req.clientId;
    out.room = Room.decode(await this.call(host, ADMIN, "OpenDirectRoom", ask.encode()));
    return out;
  }

  async listRoomMessages(req: ListRoomMessagesRequest): Promise<ListRoomMessagesResponse> {
    this.requireInit();
    const ask = new MachineListMessages();
    ask.roomId = req.roomId;
    ask.limit = req.limit;
    if (req.roomId.startsWith(SHADOW_PREFIX)) return this.shadowMessages(ask);
    return ListRoomMessagesResponse.decode(await this.call(await this.findMachine(req.machineId), ADMIN, "ListRoomMessages", ask.encode()));
  }

  /** A shadow conversation as one (shadowMessages): each machine's copy, put together by message id, in order. */
  private async shadowMessages(req: MachineListMessages): Promise<ListRoomMessagesResponse> {
    await this.ensureListed();
    const all = new MachineListMessages();
    all.roomId = req.roomId;
    const parts: ListRoomMessagesResponse[] = [];
    const unreached: string[] = [];
    let first: Error | null = null;
    for (const m of this.machines()) {
      if (!m.online) {
        unreached.push(m.machineId);
        continue;
      }
      try {
        parts.push(ListRoomMessagesResponse.decode(await this.call(m, ADMIN, "ListRoomMessages", all.encode())));
      } catch (e) {
        if (e instanceof ConnectError && e.code === "not_found") continue; // it has taken none of it
        unreached.push(m.machineId);
        if (first === null) first = e instanceof Error ? e : new Error("unreachable");
      }
    }
    if (parts.length === 0) {
      if (first !== null) throw first;
      throw new ConnectError("not_found", "no conversation " + req.roomId);
    }
    const out = new ListRoomMessagesResponse();
    const seen = new Set<string>();
    for (const p of parts) {
      if (out.room === null || (p.room !== null && millis(p.room.updatedAt) > millis(out.room.updatedAt))) out.room = p.room;
      for (const x of p.messages) {
        if (!seen.has(x.messageId)) {
          seen.add(x.messageId);
          out.messages.push(x);
        }
      }
    }
    out.messages.sort((x: RoomMessage, y: RoomMessage) => {
      const a = millis(x.at);
      const b = millis(y.at);
      if (a !== b) return a < b ? -1 : 1;
      return x.messageId < y.messageId ? -1 : x.messageId > y.messageId ? 1 : 0;
    });
    if (req.limit > 0 && out.messages.length > req.limit) out.messages = out.messages.slice(out.messages.length - req.limit);
    out.unreachedMachineIds = unreached;
    return out;
  }

  async postRoomMessage(req: PostRoomMessageRequest): Promise<RoomMessage> {
    this.requireInit();
    const ask = new MachinePost();
    ask.roomId = req.roomId;
    ask.text = req.text;
    ask.idempotencyKey = req.idempotencyKey;
    ask.mentions = req.mentions;
    ask.lightChat = req.lightChat;
    ask.resendOf = req.resendOf;
    return RoomMessage.decode(await this.call(await this.findMachine(req.machineId), ADMIN, "PostRoomMessage", ask.encode()));
  }

  async deleteRoomMessage(req: RoomMessageRef): Promise<DeleteRoomMessageResponse> {
    this.requireInit();
    const ask = new DeleteRoomMessageRequest();
    ask.roomId = req.roomId;
    ask.messageId = req.messageId;
    return DeleteRoomMessageResponse.decode(await this.call(await this.findMachine(req.machineId), ADMIN, "DeleteRoomMessage", ask.encode()));
  }

  // ---- Watch ----

  private kick(): void {
    this.screens.forEach((s: () => void) => { s(); });
  }

  private changed(ch: Change): void {
    if (ch.listsChanged) void this.keep();
    this.sessionListeners.forEach((l: (c: Change) => void) => { l(ch); });
  }

  private sessionListeners: Set<(c: Change) => void> = new Set<(c: Change) => void>();
  private keeping: boolean = false;
  private keepAgain: boolean = false;
  private keepDone: Promise<void> = Promise.resolve();

  /** Keeps the relay's lists (offline) for a start without it (keepListed, keepClients). */
  private keep(): Promise<void> {
    const rep = this.rep;
    if (rep === null || !rep.listed) return Promise.resolve();
    if (this.keeping) {
      this.keepAgain = true;
      return this.keepDone;
    }
    this.keeping = true;
    const run = async (): Promise<void> => {
      try {
        do {
          this.keepAgain = false;
          const gen = this.keepGen;
          const cur = this.rep;
          if (cur === null || !cur.listed || this.keepGen !== gen) return;
          const w = new WatchResponse();
          for (const m of cur.machines) {
            const x = LocalMachine.decode(m.encode());
            x.status = null;
            w.machines.push(x);
          }
          w.clients = cur.clients;
          if (this.rep !== cur || this.keepGen !== gen) return;
          this.keptMachines = cur.machines;
          this.keptClients = cur.clients;
          await this.p.store().set(K_KEPT, w.encode());
        } while (this.keepAgain);
      } finally {
        this.keeping = false;
      }
    };
    const p = run().catch(() => {});
    this.keepDone = p;
    return p;
  }

  private devices(machines: LocalMachine[]): Device[] {
    const out: Device[] = [];
    if (this.rep === null) return out;
    for (const e of this.rep.devices) {
      const d = new Device();
      d.keyId = e.keyId;
      d.label = e.label;
      d.platform = e.platform;
      d.legacy = e.legacy;
      d.thisDevice = e.keyId === this.deviceKeyId;
      for (const m of machines) {
        if (m.deviceKeyId === d.keyId) {
          d.machineId = m.machineId;
          d.machineOnline = m.online;
        }
      }
      out.push(d);
    }
    out.sort((a: Device, b: Device) => {
      if (a.thisDevice !== b.thisDevice) return a.thisDevice ? -1 : 1;
      return a.label < b.label ? -1 : a.label > b.label ? 1 : 0;
    });
    return out;
  }

  private mode(): string {
    return this.id !== null && !this.signedOut ? "owner" : "status";
  }

  /** What changed since a screen was last sent (shown.diff); everything the first time. */
  private diff(w: Shown, mode: string): WatchResponse {
    const out = new WatchResponse();
    const st = this.getStatus();
    const sb = st.encode();
    if (w.status === null || !same(w.status, sb)) {
      w.status = sb;
      out.status = st;
    }
    if (mode !== "owner") return out;
    const machines = this.machines();
    let changed: number[] = [];
    diffList(w.machines, machines.map((m: LocalMachine) => m.machineId), machines.map((m: LocalMachine) => m.encode()), changed, out.removedMachineIds);
    for (const i of changed) out.machines.push(machines[i]);
    const clients = this.clients();
    changed = [];
    diffList(w.clients, clients.map((c: LocalClient) => c.grantId), clients.map((c: LocalClient) => c.encode()), changed, out.removedGrantIds);
    for (const i of changed) out.clients.push(clients[i]);
    const projects = this.rep !== null ? this.rep.projects() : [];
    changed = [];
    const gone: string[] = [];
    diffList(w.projects, projects.map((p: LocalProject) => p.machineId + "/" + p.projectId), projects.map((p: LocalProject) => p.encode()), changed, gone);
    for (const i of changed) out.projects.push(projects[i]);
    for (const k of gone) {
      const r = new ProjectRef();
      const at = k.indexOf("/");
      r.machineId = k.substring(0, at);
      r.projectId = k.substring(at + 1);
      out.removedProjects.push(r);
    }
    const devices = this.devices(machines);
    changed = [];
    diffList(w.devices, devices.map((d: Device) => d.keyId), devices.map((d: Device) => d.encode()), changed, out.removedDeviceKeyIds);
    for (const i of changed) out.devices.push(devices[i]);
    return out;
  }

  /**
   * Watch: the first message has everything (reset, the status, the lists, the first page of sessions with those
   * of machines out of reach now), then each change: sessions as they change, the lists as differences.
   */
  watch(send: (r: WatchResponse) => void): Streaming {
    let stopped = false;
    let w = new Shown();
    let mode = "";
    let gen = -1;
    let round = 0;
    let ready = false;
    const first = async (): Promise<void> => {
      const r = ++round;
      ready = false;
      mode = this.mode();
      gen = this.repGen;
      if (mode === "owner" && this.rep !== null) await this.rep.settle(2000);
      if (stopped || r !== round) return;
      w = new Shown();
      const out = this.diff(w, mode);
      out.reset = true;
      if (mode === "owner" && this.rep !== null) {
        const page = this.rep.firstPage();
        out.sessions = page.sessions;
        out.next = page.next;
      }
      ready = true;
      send(out);
    };
    const onChange = (ch: Change): void => {
      if (stopped || !ready || mode !== "owner") return;
      const out = ch.listsChanged ? this.diff(w, mode) : new WatchResponse();
      out.sessions = ch.sessions;
      out.deletedSessionIds = ch.deleted;
      if (out.encode().length > 0) send(out);
    };
    const onKick = (): void => {
      if (stopped) return;
      if (this.mode() !== mode || this.repGen !== gen) {
        void first();
        return;
      }
      if (!ready) return;
      const out = this.diff(w, mode);
      if (out.encode().length > 0) send(out);
    };
    let release: () => void = () => {};
    const done = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    this.sessionListeners.add(onChange);
    this.screens.add(onKick);
    void first();
    return new Streaming(done, () => {
      stopped = true;
      this.sessionListeners.delete(onChange);
      this.screens.delete(onKick);
      release();
    });
  }
}

class OwnerLinkEvents implements LinkEvents {
  private o: Owner;
  constructor(o: Owner) {
    this.o = o;
  }
  connected(): void {
    this.o.linkConnected();
  }
  disconnected(why: Error): void {
    this.o.linkDisconnected();
  }
  refused(e: Error): void {
    void this.o.linkRefused(e);
  }
  chainChanged(chain: RootChain): void {
    this.o.linkChainChanged(chain);
  }
}
