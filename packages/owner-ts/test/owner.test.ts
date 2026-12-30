// The owner role end to end (M9–M13) against a real relay and real machines (aided with fake coding agents): set up, Watch (machines, their state and projects, sessions as they change),
// a session started, its events streamed, a message sent, interrupted; GetLogin; a machine going offline; a restart
// from what was kept; Pause and Resume.
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { DeviceKey, TlsCrypto } from "../src/crypto";
import { GetStatusRequest, InterruptSessionRequest, LogInRequest, SendMessageRequest, SetupRequest, StartSessionRequest, StreamSessionEventsRequest, WatchResponse } from "../src/gen/local";
import { MarkSessionSeenRequest, Session, SessionEvent, StartSessionRequest as SessionStart } from "../src/gen/session";
import { Owner } from "../src/owner";
import type { KeyStore, Platform, Store } from "../src/owner";
import type { Http, WsDialer } from "../src/relay";
import { cursorAt } from "../src/replica";
import { nodeCrypto, nodeKey } from "./nodecrypto";
import { nodeHttp, nodeWs } from "./nodeplatform";
import { program } from "./programs";
import { startRelay, type Relay } from "./relayfixture";

const ACCOUNT = "owner";
const PASSWORD = "correct horse battery";

/** A relay, and machines that log in to it with the owner's account, each with a project "demo". */
class World {
  relay: Relay;
  dir = mkdtempSync(join(tmpdir(), "owner-ts-world-"));
  running = new Map<string, ChildProcess>();
  /** Closed at the end: one that still follows the relay keeps a failed test from ending. */
  owners: Owner[] = [];
  constructor(relay: Relay) {
    this.relay = relay;
  }
  owner(p: Platform): Owner {
    const o = new Owner(p);
    this.owners.push(o);
    return o;
  }
  aided(name: string, ...args: string[]): string {
    const env = { ...process.env, AIDE_FAKE_PROVIDERS: "1", AIDE_ACCOUNT: ACCOUNT, AIDE_PASSWORD: PASSWORD };
    return execFileSync(program("aided"), [...args, "--data-dir", join(this.dir, name)], { encoding: "utf8", env });
  }
  /** Starts a machine and gives its id. */
  machine(name: string): string {
    const repo = join(this.dir, name + "-repo");
    mkdirSync(repo);
    writeFileSync(join(repo, "README.md"), "x\n");
    const git = (...args: string[]) => execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", ...args], { cwd: repo });
    git("init", "-q", "-b", "main");
    git("add", "-A");
    git("commit", "-q", "-m", "init");
    const said = this.aided(name, "login", this.relay.url, "--name", name, "--no-service");
    this.aided(name, "project", "add", repo, "--name", "demo", "--in-place");
    const p = spawn(program("aided"), ["run", "--data-dir", join(this.dir, name)],
      { stdio: "ignore", env: { ...process.env, AIDE_FAKE_PROVIDERS: "1" } });
    this.running.set(name, p);
    const id = said.match(/\bm_[a-z2-7]{24}\b/)?.[0];
    assert.ok(id, "aided login said no machine id: " + said);
    return id;
  }
  async stop(name: string): Promise<void> {
    const p = this.running.get(name);
    this.running.delete(name);
    if (!p) return;
    const ended = once(p, "exit");
    p.kill();
    await ended;
  }
  async close(): Promise<void> {
    for (const o of this.owners) o.close();
    for (const name of [...this.running.keys()]) await this.stop(name);
    this.relay.stop();
    rmSync(this.dir, { recursive: true, force: true });
  }
}

class MemStore implements Store {
  m = new Map<string, Uint8Array>();
  async get(k: string) { return this.m.get(k) ?? null; }
  async set(k: string, v: Uint8Array) { this.m.set(k, v); }
  async remove(k: string) { this.m.delete(k); }
}

class MemKeys implements KeyStore {
  key: DeviceKey | null = null;
  async load() { return this.key; }
  async create() { this.key = nodeKey(); return this.key; }
  async remove() { this.key = null; }
}

class NodePlatform implements Platform {
  st = new MemStore();
  ks = new MemKeys();
  crypto(): TlsCrypto { return nodeCrypto; }
  http(): Http { return nodeHttp; }
  ws(): WsDialer { return nodeWs; }
  store(): Store { return this.st; }
  keys(): KeyStore { return this.ks; }
  label() { return "test-harmony"; }
  platformName() { return "harmonyos"; }
  version() { return "0.0.0-test"; }
}

/** The screen's world, as a Watch's messages build it up. */
class Screen {
  status: any = null;
  machines = new Map<string, any>();
  projects = new Map<string, any>();
  sessions = new Map<string, Session>();
  resets = 0;
  seen: (() => void)[] = [];
  apply(r: WatchResponse) {
    if (r.reset) {
      this.resets++;
      this.machines.clear();
      this.projects.clear();
      this.sessions.clear();
    }
    if (r.status) this.status = r.status;
    for (const m of r.machines) this.machines.set(m.machineId, m);
    for (const id of r.removedMachineIds) this.machines.delete(id);
    for (const p of r.projects) this.projects.set(p.machineId + "/" + p.projectId, p);
    for (const p of r.removedProjects) this.projects.delete(p.machineId + "/" + p.projectId);
    for (const s of r.sessions) this.sessions.set(s.sessionId, s);
    for (const id of r.deletedSessionIds) this.sessions.delete(id);
    for (const f of this.seen.splice(0)) f();
  }
  async until(what: string, cond: () => boolean, ms = 20000) {
    const end = Date.now() + ms;
    while (!cond()) {
      if (Date.now() > end) throw new Error("timed out waiting for " + what);
      await new Promise<void>((done) => { this.seen.push(done); setTimeout(done, 200); });
    }
  }
}

test("the owner role against a real relay and machines", { timeout: 180000 }, async () => {
  const began = Date.now();
  const world = new World(await startRelay());
  try {
    const { url, setupCode } = world.relay;
    const p = new NodePlatform();
    const o = world.owner(p);
    await o.start();
    assert.equal(o.getStatus().initialized, false);

    const screen = new Screen();
    const watch = o.watch((r) => screen.apply(r));
    await screen.until("a status-only first screen", () => screen.resets === 1 && screen.status !== null);
    assert.equal(screen.status.initialized, false);

    // Not set up: the calls say so.
    await assert.rejects(o.getLogin(), (e: any) => e.reason === "not_set_up");

    const setup = new SetupRequest();
    setup.relayUrl = url.replace("http://", "");
    setup.setupCode = setupCode;
    setup.account = ACCOUNT;
    setup.password = PASSWORD;
    const res = await o.setup(setup);
    assert.match(res.ownerId, /^o_/);
    await assert.rejects(o.setup(setup), (e: any) => e.code === "already_exists");

    // The screen starts over as the owner's, once connected.
    await screen.until("the owner's screen, connected", () => screen.resets === 2 && screen.status?.initialized && screen.status?.relayConnected);
    assert.equal(screen.status.ownerId, res.ownerId);
    assert.equal(screen.status.account, ACCOUNT);

    const login = await o.getLogin();
    assert.equal(login.account, ACCOUNT);

    // A machine logs in with the account: listed, followed (its state and project), online.
    const alpha = world.machine("alpha");
    await screen.until("alpha online with its state and project", () => {
      const m = screen.machines.get(alpha);
      return m?.online && m?.status !== null && screen.projects.has(alpha + "/demo");
    }, 60000);
    assert.equal(screen.machines.get(alpha).machineName, "alpha");

    // A session started on it (by its name), seen on the screen, its events streamed.
    const start = new StartSessionRequest();
    start.machineId = "alpha";
    start.session = new SessionStart();
    start.session.projectId = "demo";
    start.session.agent = "claude";
    start.session.prompt = "say hello from the fake agent";
    const started = await o.startSession(start);
    const sid = started.session!.sessionId;
    assert.match(sid, /^s_/);
    await screen.until("the session on the screen", () => screen.sessions.has(sid));

    const events: SessionEvent[] = [];
    const ask = new StreamSessionEventsRequest();
    ask.sessionId = sid;
    ask.follow = true;
    const stream = o.streamSessionEvents(ask, (e) => events.push(e));
    await screen.until("the agent's reply", () => events.some((e) => e.agentMessage?.text.includes("hello from the fake agent")), 30000);

    const send = new SendMessageRequest();
    send.sessionId = sid;
    send.text = "say again";
    send.clientMessageId = "m1";
    assert.equal((await o.sendMessage(send)).session!.sessionId, sid);
    await screen.until("the second reply", () => events.some((e) => e.agentMessage?.text.includes("again")), 30000);

    const seen = new MarkSessionSeenRequest();
    seen.sessionId = sid;
    seen.opened = true;
    assert.equal((await o.markSessionSeen(seen)).session!.sessionId, sid);
    const stop = new InterruptSessionRequest();
    stop.sessionId = sid;
    await o.interruptSession(stop);
    stream.cancel();
    await stream.done;

    // The sessions before a later one: this one, and nothing after it.
    start.session.prompt = "say something later";
    const later = (await o.startSession(start)).session!;
    const older = await o.listOlderSessions(cursorAt(later));
    assert.deepEqual(older.sessions.map((s) => s.sessionId), [sid]);
    assert.equal(older.next, null);
    assert.equal((await o.listOlderSessions(cursorAt(older.sessions[0]))).sessions.length, 0);

    // A bad session id, and one no machine owns.
    await assert.rejects(o.sendMessage(Object.assign(new SendMessageRequest(), { sessionId: "nope" })), (e: any) => e.reason === "bad_session_id");
    await assert.rejects(o.sendMessage(Object.assign(new SendMessageRequest(), { sessionId: "s_zzzz_1" })), (e: any) => e.reason === "session_no_machine");

    // The machine goes: offline on the screen, its session kept.
    await world.stop("alpha");
    await screen.until("alpha offline", () => screen.machines.get(alpha)?.online === false, 60000);
    assert.ok(screen.sessions.has(sid));

    // Pause and Resume keep working.
    o.pause();
    await o.resume();
    await screen.until("connected after resume", () => screen.status?.relayConnected);
    watch.cancel();
    await watch.done;

    console.log("first owner done after", Date.now() - began, "ms; events", events.length);
    o.close();
    // Started again from what was kept: set up, the machine listed, connected.
    const again = world.owner(p);
    await again.start();
    const st = again.getStatus();
    assert.equal(st.initialized, true);
    assert.equal(st.ownerId, res.ownerId);
    const screen2 = new Screen();
    const w2 = again.watch((r) => screen2.apply(r));
    await screen2.until("alpha listed again", () => screen2.machines.has(alpha) && screen2.status?.relayConnected, 30000);
    w2.cancel();
    console.log("owner flow took", Date.now() - began, "ms");
  } finally {
    await world.close();
  }
});
