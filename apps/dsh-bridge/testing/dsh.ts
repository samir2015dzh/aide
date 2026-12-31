// A DSH Host in memory, for the plugin's tests and the Host stand-in of the
// e2e tests: the services and events native.ts runs a session with, in the
// shapes and the order DSH 0.3.0-rc.4 has them (session-controller, agent,
// session, user-approval, user-questions). Its model does what a message
// says: see reply. Given a home, it keeps its sessions there as DSH does,
// and one made on the same home afterwards (DSH restarted) has them, not
// open: see StoredSessions.

import { randomUUID } from "node:crypto";
import { appendFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";

type Listener = (...args: never[]) => unknown;
type Content = { type: string; text?: string }[];
interface Message {
  id: string;
  role: "user";
  content: Content;
  source: { kind: string; rpcId?: string };
}
interface Selection {
  provider: string;
  model: string;
  reasoningEffort?: string;
}

export class FakeAgent {
  readonly id: string;
  readonly dsh: FakeDsh;
  status: "idle" | "running" = "idle";
  readonly session: { id: string; seq: number; header: { id: string; cwd: string; createdAt: number }; log: { type: string; data: unknown }[]; title: string; requestContext(): { contextWindow: number } };
  selection: Selection;
  permission = "workspace-write";
  readonly inbox: { nextTurn: Message[]; nextStep: Message[] } = { nextTurn: [], nextStep: [] };
  readonly plugins: { config: { serverName: string }; disposed: boolean }[] = [];
  turn = 0;
  private abort = new AbortController();
  private idle: Promise<void> = Promise.resolve();

  constructor(dsh: FakeDsh, id: string, cwd: string) {
    this.dsh = dsh;
    this.id = id;
    this.session = { id, seq: 0, header: { id, cwd, createdAt: Date.now() }, log: [], title: "", requestContext: () => ({ contextWindow: 1000 }) };
    this.selection = { ...dsh.defaultModel };
  }

  readonly model = {
    current: () => ({ ...this.selection }),
    select: (s: Selection) => {
      if (!this.dsh.keepsModel) this.selection = { ...s };
    },
  };

  readonly ctx = {
    plugin: (_plugin: unknown, config: unknown) => {
      const p = { config: config as { serverName: string }, disposed: false };
      this.plugins.push(p);
      const ready = this.dsh.mcpFails ? Promise.reject(new Error(this.dsh.mcpFails)) : Promise.resolve();
      return Object.assign(ready, { dispose: async () => void (p.disposed = true) });
    },
  };

  append(type: string, data: unknown) {
    this.session.log.push({ type, data });
    this.session.seq++;
    this.dsh.stored?.append(this.id, { type, seq: this.session.seq, time: Date.now(), data });
    this.dsh.emit("session/event", this.session, { type, seq: this.session.seq, data });
  }

  say(text: string) {
    this.append("assistant/message", { turn: this.turn, message: { id: randomUUID(), content: [{ type: "reasoning", text: "hm" }, { type: "text", text }] }, usage: {} });
  }

  whenIdle() {
    return this.idle;
  }

  send(m: Message, target: "nextTurn" | "nextStep") {
    this.append("agent/inbox/spliced", { target: target === "nextTurn" ? "next-turn" : "next-step", start: this.inbox[target].length, inserted: [m] });
    this.inbox[target].push(m);
    if (this.status === "idle") {
      this.abort = new AbortController();
      this.setStatus("running");
      this.idle = this.drive();
    }
  }

  /** Why its turn is stopped, as DSH logs it: "user" (a stop button), "disposed" (DSH closing). */
  private cause = { kind: "user" };

  cancel(cause: { kind?: string }, options?: { keepInbox?: boolean }) {
    if (!options?.keepInbox) this.inbox.nextTurn.length = this.inbox.nextStep.length = 0;
    this.cause = { kind: cause.kind ?? "user" };
    this.abort.abort();
  }

  private setStatus(status: "idle" | "running") {
    this.status = status;
    this.dsh.emit("agent/status", { agent: this, status });
  }

  private take(from: "nextTurn" | "nextStep") {
    const m = this.inbox[from].shift()!;
    this.dsh.emit("agent/inbox/claimed", { agent: this, message: m, turn: this.turn });
    this.append("user/message", m);
    return m.content.map((c) => c.text ?? `[${c.type}]`).join("");
  }

  private async drive() {
    await new Promise((r) => setTimeout(r, 1));
    while (this.inbox.nextTurn.length > 0) {
      this.turn++;
      this.append("turn/start", { turn: this.turn });
      const text = this.take("nextTurn");
      if (text === "block") {
        this.append("turn/end", { turn: this.turn, reason: { kind: "blocked" } });
        continue;
      }
      let reason: { kind: string; reason?: { kind: string }; error?: { message: string } } = { kind: "completed" };
      try {
        await this.reply(text);
      } catch (e) {
        reason = this.abort.signal.aborted ? { kind: "aborted", reason: this.cause } : { kind: "error", error: { message: (e as Error).message } };
      }
      this.append("turn/end", { turn: this.turn, reason });
      if (this.abort.signal.aborted) this.abort = new AbortController();
    }
    this.setStatus("idle");
  }

  /**
   * "cwd": its folder. "wait": until it is steered ("steered: <text>") or
   * stopped. "run": a tool call, which asks for approval. "ask": a question.
   * "fail": the turn fails. "settings": its model and permissions. Anything
   * else: said back.
   */
  private async reply(text: string): Promise<void> {
    const stopped = new Promise<never>((_, reject) => this.abort.signal.addEventListener("abort", () => reject(new Error("aborted")), { once: true }));
    stopped.catch(() => {});
    const word = text.split("\n").at(-1)!.trim();
    switch (word) {
      case "cwd":
        return this.say(`cwd: ${this.session.header.cwd}`);
      case "wait":
        this.say("waiting");
        while (this.inbox.nextStep.length === 0) await Promise.race([new Promise((r) => setTimeout(r, 5)), stopped]);
        return this.say(`steered: ${this.take("nextStep")}`);
      case "run": {
        const callId = randomUUID();
        this.append("tool/call", { turn: this.turn, callId, name: "bash", arguments: '{"command":"make"}' });
        const outcome = await Promise.race([this.dsh.waterfall("approval/request", { agent: this, callId, toolName: "bash" }, async () => "unavailable"), stopped]);
        const ok = outcome === "allowed-once";
        this.append("tool/result", { turn: this.turn, message: { id: randomUUID(), toolCallId: callId, isError: !ok, content: [{ type: "text", text: String(outcome) }] } });
        return this.say(`tool: ${String(outcome)}`);
      }
      case "ask": {
        const questions = [{ id: "q1", header: "Color", question: "Which?", options: [{ label: "red", description: "warm" }, { label: "blue" }] }];
        const a = await Promise.race([this.dsh.waterfall("user-questions/request", { agent: this, questions }, async () => Promise.reject(new Error("nobody answers"))), stopped]);
        return this.say(`answer: ${JSON.stringify((a as { answers: unknown }).answers)}`);
      }
      case "fail":
        throw new Error("no API key for provider route");
      case "settings":
        return this.say(`settings: ${JSON.stringify({ ...this.selection, permission: this.permission })}`);
      default:
        return this.say(`you said: ${text}`);
    }
  }
}

interface FakeWorkspace {
  id: string;
  path: string;
  title: string;
  sessionIds: string[];
  attachSession(id: string): Promise<void>;
  detachSession(id: string): Promise<void>;
}

interface Header {
  id: string;
  cwd: string;
  createdAt: number;
}

const named = (name: string, message: string) => Object.assign(new Error(message), { name });

/**
 * DSH's sessions on disk (@deepseek-ai/dsh-session-persistence-jsonl,
 * uncompressed) and its workspaces' file. A session has its write lock taken
 * while an Agent runs it or a "write" handle is open.
 */
class StoredSessions {
  readonly home: string;
  private readonly dsh: FakeDsh;
  private readonly writers = new Set<string>();
  constructor(dsh: FakeDsh, home: string) {
    this.dsh = dsh;
    this.home = home;
  }

  private folder(id: string): string | undefined {
    const root = join(this.home, "sessions");
    const dirs = existsSync(root) ? readdirSync(root).map((p) => join(root, p, id)) : [];
    return dirs.find((d) => existsSync(join(d, "session.v4.jsonl")));
  }

  create(h: Header) {
    const dir = join(this.home, "sessions", h.cwd.replace(/[^A-Za-z0-9]+/g, "-"), h.id);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "session.lock"), "");
    writeFileSync(join(dir, "session.v4.jsonl"), JSON.stringify({ type: "session", version: 4, isSeeded: false, ...h }) + "\n");
  }

  append(id: string, event: object) {
    appendFileSync(join(this.folder(id)!, "session.v4.jsonl"), JSON.stringify(event) + "\n");
  }

  read(id: string): { header: Header; events: { type: string; data: unknown }[] } | undefined {
    const dir = this.folder(id);
    if (!dir) return undefined;
    const [header, ...events] = readFileSync(join(dir, "session.v4.jsonl"), "utf8").trim().split("\n").map((l) => JSON.parse(l));
    return { header, events };
  }

  readonly persistence = {
    stat: async (id: string) => this.read(id),
    open: async (id: string, access: "read" | "write") => {
      const s = this.read(id);
      if (!s) throw named("SessionPersistenceNotFoundError", `session "${id}" not found`);
      if (access === "write") {
        if (this.dsh.agents.has(id) || this.writers.has(id)) throw named("SessionAlreadyOwnedError", `session "${id}" is already owned by an active write handle`);
        this.writers.add(id);
      }
      return { header: s.header, read: async (from = 0, n = s.events.length) => ({ events: s.events.slice(from, from + n) }), close: async () => void this.writers.delete(id) };
    },
  };

  private get workspaceFile() {
    return join(this.home, "storages", "fake-workspaces.json");
  }

  workspaces(): { id: string; path: string; title: string; sessionIds: string[] }[] {
    return existsSync(this.workspaceFile) ? JSON.parse(readFileSync(this.workspaceFile, "utf8")) : [];
  }

  private get archiveFile() {
    return join(this.home, "storages", "fake-archive.json");
  }

  archived(): string[] {
    return existsSync(this.archiveFile) ? JSON.parse(readFileSync(this.archiveFile, "utf8")) : [];
  }

  saveWorkspaces() {
    mkdirSync(join(this.home, "storages"), { recursive: true });
    writeFileSync(this.workspaceFile, JSON.stringify(this.dsh.workspaces));
    writeFileSync(this.archiveFile, JSON.stringify(this.dsh.archived));
  }
}

export class FakeDsh {
  private readonly listeners = new Map<string, Listener[]>();
  readonly stored: StoredSessions | undefined;
  readonly agents = new Map<string, FakeAgent>();
  readonly workspaces: FakeWorkspace[] = [];
  archived: string[] = [];
  defaultModel: Selection = { provider: "magpie", model: "group/deepseek-v4.1-flash" };
  /** A DSH that keeps the model it has, whatever it is told. */
  keepsModel = false;
  /** Why an MCP server does not start; "": it does. */
  mcpFails = "";

  constructor(home?: string) {
    this.stored = home ? new StoredSessions(this, home) : undefined;
    this.services.sessionPersistence = this.stored?.persistence;
    Object.defineProperty(this.services.workspaceRegistry, "archivedSessionIds", { get: () => this.archived });
    this.archived = this.stored?.archived() ?? [];
    for (const w of this.stored?.workspaces() ?? []) this.workspaces.push(this.workspace(w.id, w.path, w.title, w.sessionIds));
  }

  private workspace(id: string, path: string, title: string, sessionIds: string[]): FakeWorkspace {
    const ws: FakeWorkspace = {
      id,
      path,
      title,
      sessionIds,
      attachSession: async (id) => {
        const cwd = (this.agents.get(id)?.session ?? this.stored?.read(id))?.header.cwd;
        if (!cwd || !existsSync(cwd) || realpathSync(cwd) !== path) throw new Error(`session ${id} does not work in ${path}`);
        if (!ws.sessionIds.includes(id)) ws.sessionIds.push(id);
        this.stored?.saveWorkspaces();
      },
      detachSession: async (id) => {
        ws.sessionIds = ws.sessionIds.filter((x) => x !== id);
        this.stored?.saveWorkspaces();
      },
    };
    return ws;
  }

  private setArchived(id: string, archived: boolean) {
    if (!this.workspaces.some((w) => w.sessionIds.includes(id))) throw named("WorkspaceUnknownSessionError", `session "${id}" not found`);
    if (archived && this.agents.get(id)?.status === "running") throw named("WorkspaceActiveSessionError", `session "${id}" is at work`);
    this.archived = [...this.archived.filter((x) => x !== id), ...(archived ? [id] : [])];
    this.stored?.saveWorkspaces();
  }

  on(name: string, f: Listener, options?: { prepend?: boolean }) {
    const all = this.listeners.get(name) ?? [];
    this.listeners.set(name, options?.prepend ? [f, ...all] : [...all, f]);
    return () => {
      this.listeners.set(name, (this.listeners.get(name) ?? []).filter((x) => x !== f));
    };
  }

  emit(name: string, ...args: unknown[]) {
    for (const f of this.listeners.get(name) ?? []) (f as (...a: unknown[]) => unknown)(...args);
  }

  waterfall(name: string, request: unknown, last: () => Promise<unknown>): Promise<unknown> {
    const chain = [...(this.listeners.get(name) ?? [])] as unknown as ((r: unknown, next: () => Promise<unknown>) => Promise<unknown>)[];
    const next = (i: number): Promise<unknown> => (i < chain.length ? chain[i]!(request, () => next(i + 1)) : last());
    return next(0);
  }

  private message(content: Content, requestId: string): Message {
    return { id: randomUUID(), role: "user", content, source: { kind: "user", rpcId: requestId } };
  }

  /** A message typed in a window of DSH Desktop. */
  type(sessionId: string, text: string) {
    this.agents.get(sessionId)!.send(this.message([{ type: "text", text }], randomUUID()), "nextTurn");
  }

  /** The session's Agent, restored from disk for one not open. */
  live(id: string): FakeAgent {
    let a = this.agents.get(id);
    const s = a ? undefined : this.stored?.read(id);
    if (s) {
      a = new FakeAgent(this, id, s.header.cwd);
      a.session.log.push(...s.events);
      a.session.title = (s.events.findLast((e) => e.type === "session/title")?.data as { title: string } | undefined)?.title ?? "";
      a.session.seq = s.events.length;
      a.turn = s.events.filter((e) => e.type === "turn/start").length;
      this.agents.set(id, a);
    }
    if (!a) throw Object.assign(new Error(`session "${id}" not found`), { code: "session/not-found" });
    return a;
  }

  readonly services: Record<string, unknown> = {
    sessionController: {
      create: async ({ workspaceId, sessionId = `session-${randomUUID()}` }: { workspaceId: string; sessionId?: string }) => {
        const ws = this.workspaces.find((w) => w.id === workspaceId);
        if (!ws) throw Object.assign(new Error(`workspace "${workspaceId}" not found`), { code: "workspace/not-found" });
        const agent = new FakeAgent(this, sessionId, ws.path);
        this.agents.set(agent.id, agent);
        this.stored?.create(agent.session.header);
        this.emit("session/created", agent.session);
        await ws.attachSession(agent.id);
        return { sessionId: agent.id };
      },
      resolveAgent: async (id: string) => {
        try {
          return { agent: this.live(id) };
        } catch (error) {
          return { error };
        }
      },
      prompt: async (r: { sessionId: string; requestId: string; mode: "queue" | "steer"; content: Content }) => {
        this.live(r.sessionId).send(this.message(r.content, r.requestId), r.mode === "steer" ? "nextStep" : "nextTurn");
        return { accepted: true };
      },
      cancel: ({ sessionId }: { sessionId: string }) => this.live(sessionId).cancel({ kind: "user" }, { keepInbox: true }),
      updateQueue: async ({ sessionId, itemId }: { sessionId: string; itemId: string }) => {
        const { inbox } = this.live(sessionId);
        for (const q of [inbox.nextTurn, inbox.nextStep]) {
          const i = q.findIndex((m) => m.id === itemId);
          if (i >= 0) return void q.splice(i, 1);
        }
        throw Object.assign(new Error("queued item is no longer pending"), { code: "session/queue-item-not-found" });
      },
      rename: async ({ sessionId, title }: { sessionId: string; title: string }) => {
        this.live(sessionId).session.title = title;
        this.live(sessionId).append("session/title", { title });
        return { title, seq: 1 };
      },
    },
    agents: { get: (id: string) => this.agents.get(id) },
    sessions: { get: (id: string) => this.agents.get(id)?.session, flush: async () => {} },
    workspaceRegistry: {
      resolveByPath: async (path: string) => {
        const real = realpathSync(path); // ENOENT for a folder that is gone, as DSH's
        return this.workspaces.find((w) => w.path === real);
      },
      create: async (path: string, title?: string) => {
        const ws = this.workspace(`ws-${this.workspaces.length + 1}`, realpathSync(path), title ?? basename(path), []);
        this.workspaces.push(ws);
        return ws;
      },
      list: () => this.workspaces,
      archiveSession: async (id: string) => this.setArchived(id, true),
      unarchiveSession: async (id: string) => this.setArchived(id, false),
    },
    llm: {
      listProviders: () => [{ id: "magpie", name: "Magpie" }],
      listModels: async () => [{ id: "group/deepseek-v4.1", name: "V4.1" }, { id: "group/deepseek-v4.1-flash", name: "V4.1 Flash" }],
      resolveModelInfo: async () => ({ reasoning: { efforts: [{ id: "low", name: "Low" }, { id: "high", name: "High" }] } }),
      resolveCallConfig: async (s: Selection) => {
        if (s.provider !== "magpie" || !s.model.startsWith("group/deepseek-v4.1")) throw new Error(`unknown model ${s.model}`);
        if (s.reasoningEffort !== undefined && !["low", "high"].includes(s.reasoningEffort)) throw new Error(`unknown effort ${s.reasoningEffort}`);
        return s;
      },
    },
    permissionPresets: {
      catalog: () => ({ options: ["workspace-write", "danger-full-access", "custom"].map((value) => ({ value, name: value })) }),
      names: ["workspace-write", "danger-full-access"],
      current: (session: { id: string }) => this.agents.get(session.id)?.permission,
    },
    commands: {
      find: (_agent: unknown, name: string) => (name === "permission" ? {} : undefined),
      execute: async (agent: FakeAgent, line: string) => {
        agent.permission = line.split(" ")[1]!;
        agent.append("command/run", { name: "permission", args: ` ${agent.permission}` });
        agent.append("permission/preset", { preset: agent.permission });
        agent.append("agent/inbox/spliced", { target: "next-step", start: 0, inserted: [{ id: randomUUID(), role: "user", content: [], source: { kind: "user-approval" } }] });
        agent.append("command/done", { kind: "success" });
        return { result: { kind: "success" } };
      },
    },
    tokenMeter: { measure: () => ({ totalTokens: 42 }) },
  };

  readonly ctx = {
    get: (name: string) => this.services[name],
    on: (name: string, f: Listener, options?: object) => this.on(name, f, options),
  };
}
