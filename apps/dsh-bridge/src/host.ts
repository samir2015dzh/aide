// What the bridge asks of the DSH Host it runs in, through the services DSH
// itself exposes in-process (the same ones Agents Anywhere's bridge calls):
// the session controller's prompt, in queue mode, and the live Agent's
// cancel; and the workspace registry's attachSession, which puts a session
// Aide started in DSH Desktop's sidebar (工单 #279), and its archiveSession
// and unarchiveSession, which archive one as Aide does. Nothing here reads or
// writes DSH's files, and nothing takes a session's write lock behind DSH's
// back: a prompt goes to the Host that owns the session, as one typed in its
// own window would.
//
// Checked against DSH 0.2.2-rc.5 and 0.3.0-rc.2 (工单 #279): every service
// below has the same shape in both, but sessionProjections.snapshot, which
// 0.3.0 keeps as a deprecated name of getProjections. The archive set and
// its errors (by name) are the same in 0.2.2-rc.1 and 0.3.0-rc.2.

/** The parts of a Cordis context the bridge uses. */
export interface DshContext {
  get(name: string): unknown;
  /** Cordis's event bus; a Host that has none publishes nothing. */
  emit?(name: string, ...args: unknown[]): unknown;
}

interface SessionController {
  prompt(request: { sessionId: string; requestId: string; mode: "queue" | "steer"; content: { type: "text"; text: string }[] }, signal: AbortSignal): Promise<unknown>;
  resolveAgent?(sessionId: string): Promise<{ agent: Agent } | { error: unknown }>;
  selectModel?(request: { sessionId: string; provider: string; model: string; reasoningEffort?: string }): Promise<unknown>;
}

interface Agent {
  id?: string;
  status?: string;
  session?: unknown;
  cancel(reason: { kind: "user" }): unknown;
}

// DSH's model service, permission presets, commands and projections, as Agents Anywhere's bridge uses them.
interface Llm {
  listProviders(): { id: string; name?: string }[];
  listModels(provider: string): Promise<{ id: string; name?: string }[]>;
  resolveModelInfo(provider: string, model: string): Promise<{ reasoning?: { efforts?: { id: string; name?: string }[] } }>;
  resolveCallConfig(selection: { provider: string; model: string; reasoningEffort?: string }): Promise<unknown>;
}

interface PermissionPresets {
  catalog(): { options: { value: string; name: string; description?: string }[] };
  names: readonly string[];
  current(session: unknown): string | undefined;
}

interface Commands {
  find(agent: Agent, name: string): unknown;
  execute(agent: Agent, line: string, args: unknown[], signal: AbortSignal): Promise<{ result: { kind: string; text?: string } } | undefined>;
}

// getProjections since 0.3.0, where snapshot is its deprecated name; 0.2.2 has snapshot alone.
type ProjectionRead = (session: unknown, keys: string[]) => { values: { modelSelection?: { next?: (Model & { reasoningEffort?: string }) | null } } };
interface Projections {
  getProjections?: ProjectionRead;
  snapshot?: ProjectionRead;
}

/** A model as DSH names it; effort "" for the model's default. */
export interface Model {
  provider: string;
  model: string;
  effort?: string;
}

/** What the session goes on with, set before a message (unset: as it is). */
export interface Selections {
  model?: Model;
  permission?: string;
}

/** The models and permission presets DSH offers, and what the session has now. */
export interface SessionOptions {
  models: { provider: string; providerName: string; model: string; modelName: string; efforts: string[] }[];
  permissions: { id: string; name: string; description: string }[];
  current: { model?: Model; permission?: string };
}

interface Agents {
  get(id: string): Agent | undefined;
}

interface Sessions {
  get?(id: string): { header?: SessionHeader } | undefined;
  flush?(session: unknown): Promise<unknown>;
}

// A session's header as DSH stores it: the folder it works in, and what made it.
interface SessionHeader {
  id?: string;
  cwd?: string;
  origin?: string;
  createdAt?: number;
  parentSession?: string;
}

interface SessionPersistence {
  stat(id: string): Promise<{ header: SessionHeader; formatStatus?: string } | undefined>;
}

// DSH's workspaces, as DSH Desktop's sidebar groups sessions by them
// (@deepseek-ai/dsh-workspace: ctx.workspaceRegistry).
interface WorkspaceRegistry {
  resolveByPath(path: string): Promise<Workspace | undefined>;
  create(path: string, title?: string): Promise<Workspace>;
  // The registry-global archive set DSH Desktop's sidebar hides. archiveSession
  // refuses an unknown session (WorkspaceUnknownSessionError) and, without
  // stopActivity, an active one (WorkspaceActiveSessionError); an id already
  // archived, or not archived for unarchiveSession, resolves without writing.
  archiveSession?(sessionId: string, options?: { stopActivity?: boolean }): Promise<void>;
  unarchiveSession?(sessionId: string): Promise<void>;
  readonly archivedSessionIds?: readonly string[];
}

interface Workspace {
  readonly id: string;
  readonly path: string;
  readonly title?: string;
  readonly sessionIds: readonly string[];
  attachSession(sessionId: string): Promise<void>;
}

/** Where attach put a session: its workspace, whether that was made for it, whether the session was new to it. */
export interface Attached {
  workspaceId: string;
  path: string;
  title: string;
  created: boolean;
  added: boolean;
  /** Whether open windows were told (or DSH itself lists it, live there). */
  announced: boolean;
}

/** A session Aide runs, as aided has it now: at work or not, and its title. */
export interface ShowSession {
  sessionId: string;
  running: boolean;
  title?: string;
}

interface Shown {
  running: boolean;
  title: string;
  /** When the turn that runs began to show; 0 when none does. */
  startedAt: number;
  /** When the row last went out. */
  at: number;
}

// How often an unchanged row goes out again, and how long a running one is
// believed with no word from aided (which sends every 10 s).
const SHOW_AGAIN_RUNNING_MS = 9_000;
const SHOW_AGAIN_MS = 60_000;
const SHOW_LEASE_MS = 45_000;

/** A refusal the bridge reports with its code (BridgeError on the wire). */
export class BridgeError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

/** What Aide asks: the Host's own view of one session, a prompt, a cancel. */
export interface Host {
  /** Which services the Host has (a profile without them can't take prompts). */
  services(): { sessionController: boolean; agents: boolean };
  /** live: the session's Agent runs in this Host (it holds the session); status: its own word for it. */
  state(sessionId: string): { live: boolean; status: string };
  /** Queues text as the next message in the session (a new turn when idle), after setting what selections name. */
  prompt(sessionId: string, requestId: string, text: string, signal: AbortSignal, selections?: Selections): Promise<void>;
  /** The models and permission presets the session may be set to, and its own. */
  options(sessionId: string): Promise<SessionOptions>;
  /** Stops the session's current turn; false when no Agent runs it here. */
  cancel(sessionId: string): boolean;
  /**
   * Puts a session another DSH process wrote (Aide's, through `dsh --profile
   * acp`) in DSH Desktop's sidebar: in the workspace of the folder it works
   * in, made (named title) when there is none, as DSH's own first start
   * groups its history.
   */
  attach(sessionId: string, title?: string): Promise<Attached>;
  /**
   * Shows Aide's sessions (all aided has to say of, each time) in open DSH
   * Desktop windows as they are now: the row, its title, whether it works.
   */
  show(sessions: ShowSession[]): Promise<{ shown: number }>;
  /**
   * Archives a session in DSH Desktop's sidebar, or brings it back (archived
   * false), through DSH's own workspace registry, so DSH writes its own
   * workspace file. changed: false when it already was so.
   */
  archive(sessionId: string, archived: boolean): Promise<{ archived: boolean; changed: boolean }>;
}

/** The Host as DSH's own services give it. */
export class DshHost implements Host {
  private readonly ctx: DshContext;
  private readonly shown = new Map<string, Shown>();
  private lease: ReturnType<typeof setTimeout> | undefined;
  constructor(ctx: DshContext) {
    this.ctx = ctx;
  }

  private controller(): SessionController | undefined {
    const c = this.ctx.get("sessionController") as SessionController | undefined;
    return typeof c?.prompt === "function" ? c : undefined;
  }

  private agents(): Agents | undefined {
    const a = this.ctx.get("agents") as Agents | undefined;
    return typeof a?.get === "function" ? a : undefined;
  }

  services() {
    return { sessionController: this.controller() !== undefined, agents: this.agents() !== undefined };
  }

  state(sessionId: string) {
    const agent = this.agents()?.get(sessionId);
    return { live: agent !== undefined, status: agent?.status ?? "" };
  }

  private get<T>(name: string): T | undefined {
    return (this.ctx.get(name) ?? undefined) as T | undefined;
  }

  /** The model the session's next step uses, from DSH's modelSelection projection. */
  private modelSelection(session: unknown) {
    const p = this.get<Projections>("sessionProjections");
    const read = p?.getProjections ?? p?.snapshot;
    return read?.call(p, session, ["modelSelection"]).values.modelSelection?.next ?? undefined;
  }

  async attach(sessionId: string, title?: string): Promise<Attached> {
    const registry = this.get<WorkspaceRegistry>("workspaceRegistry");
    if (typeof registry?.resolveByPath !== "function" || typeof registry.create !== "function") {
      throw new BridgeError("unavailable", "this DSH keeps no workspaces (not DSH Desktop's profile?)");
    }
    // The header as DSH has it: live in this Host, or as its other process wrote it.
    const sessions = this.get<Sessions>("sessions");
    let header = typeof sessions?.get === "function" ? sessions.get(sessionId)?.header : undefined;
    if (!header) {
      const persistence = this.get<SessionPersistence>("sessionPersistence");
      if (typeof persistence?.stat !== "function") throw new BridgeError("unavailable", "this DSH has no session store a plugin can read");
      header = (await persistence.stat(sessionId))?.header;
    }
    // Not written yet: DSH writes a session once its first message is in.
    if (!header) throw new BridgeError("not-found", "DSH has not written this session yet");
    if (header.origin === "subagent" || header.origin === "side") throw new BridgeError("bad-request", "a subagent's or side conversation's session has no place of its own in the sidebar");
    if (!header.cwd) throw new BridgeError("bad-request", "the session names no folder it works in");
    let ws: Workspace | undefined;
    try {
      ws = await registry.resolveByPath(header.cwd);
    } catch (e) {
      // The folder is gone (a worktree removed): no workspace can take the session.
      throw new BridgeError("gone", `the session's folder ${header.cwd} is gone: ${dshMessage(e)}`);
    }
    const created = ws === undefined;
    try {
      ws ??= await registry.create(header.cwd, title || undefined);
    } catch (e) {
      throw new BridgeError("failed", `DSH did not make a workspace for ${header.cwd}: ${dshMessage(e)}`);
    }
    const added = !ws.sessionIds.includes(sessionId);
    try {
      await ws.attachSession(sessionId);
    } catch (e) {
      throw new BridgeError("failed", `DSH did not put the session in the workspace ${ws.path}: ${dshMessage(e)}`);
    }
    // In its workspace either way: a window not told shows it once it pulls its list.
    const announced = await this.announce(sessionId, this.shown.get(sessionId)).catch(() => false);
    return { workspaceId: ws.id, path: ws.path, title: ws.title ?? "", created, added, announced };
  }

  async archive(sessionId: string, archived: boolean) {
    const registry = this.get<WorkspaceRegistry>("workspaceRegistry");
    if (typeof registry?.archiveSession !== "function" || typeof registry.unarchiveSession !== "function") {
      throw new BridgeError("unavailable", "this DSH keeps no archive a plugin can set (not DSH Desktop's profile?)");
    }
    const was = registry.archivedSessionIds?.includes(sessionId);
    try {
      // No stopActivity: a session at work in DSH stays as it is, and Aide asks again later.
      if (archived) await registry.archiveSession(sessionId);
      else await registry.unarchiveSession(sessionId);
    } catch (e) {
      const name = e instanceof Error ? e.name : "";
      if (name === "WorkspaceUnknownSessionError") throw new BridgeError("not-found", dshMessage(e));
      if (name === "WorkspaceActiveSessionError") throw new BridgeError("busy", dshMessage(e));
      throw new BridgeError("failed", `DSH did not ${archived ? "archive" : "unarchive"} the session: ${dshMessage(e)}`);
    }
    return { archived, changed: was === undefined ? true : was !== archived };
  }

  // An open DSH Desktop window lists a session another process wrote only
  // when it pulls the list again (a restart or a reconnect); a workspace
  // member without its row waits for it. So its row goes out as DSH's own
  // session controller announces a session (api-session/added, which every
  // open window takes as "add or update this row"; 工单 #300). Its title and
  // whether it works now are Aide's word: the process that runs it is Aide's,
  // and DSH Desktop's own list would say untitled and not running. false: no
  // row went out (no event bus, or DSH has no such session on disk). One live
  // in this Host is DSH's own to announce.
  private async announce(sessionId: string, shown?: Shown): Promise<boolean> {
    if (typeof this.ctx.emit !== "function") return false;
    const live = () => this.get<Sessions>("sessions")?.get?.(sessionId) !== undefined;
    if (live()) return true;
    const stored = await this.get<SessionPersistence>("sessionPersistence")?.stat?.(sessionId);
    if (!stored?.header.cwd) return false;
    if (live()) return true; // opened here meanwhile
    const { header, formatStatus } = stored;
    this.ctx.emit("api-session/added", {
      sessionId,
      updatedAt: Math.max(header.createdAt ?? 0, shown?.startedAt ?? 0),
      agentAvailable: false,
      ...(formatStatus === undefined ? {} : { formatStatus }),
      running: shown?.running ?? false,
      blank: false, // DSH hides a blank one; Aide's has its first message
      cwd: header.cwd,
      ...(header.parentSession === undefined ? {} : { parentSessionId: header.parentSession }),
      ...(header.origin === undefined ? {} : { origin: header.origin }),
      // "cached" never outranks a title DSH itself has read from the session.
      ...(shown?.title ? { projections: { kind: "cached", asOfSeq: 0, values: { title: shown.title } } } : {}),
    });
    // An existing row keeps its time but for this event: the list is by it.
    if (shown?.startedAt) this.ctx.emit("api-session/activity", sessionId, shown.startedAt);
    return true;
  }

  async show(sessions: ShowSession[]): Promise<{ shown: number }> {
    const now = Date.now();
    for (const s of sessions) {
      const was = this.shown.get(s.sessionId);
      const next: Shown = { running: s.running, title: s.title ?? "", startedAt: s.running ? (was?.running ? was.startedAt : now) : 0, at: now };
      const same = was !== undefined && was.running === next.running && was.title === next.title;
      // Again now and then: a window that pulled DSH's list since (a
      // reconnect) has DSH Desktop's own word for it back.
      if (same && now - was.at < (s.running ? SHOW_AGAIN_RUNNING_MS : SHOW_AGAIN_MS)) continue;
      if (await this.announce(s.sessionId, next)) this.shown.set(s.sessionId, next);
    }
    // One aided no longer names: none of its turns runs.
    const named = new Set(sessions.map((s) => s.sessionId));
    for (const [id, was] of [...this.shown]) {
      if (named.has(id)) continue;
      if (was.running) await this.announce(id, { ...was, running: false, startedAt: 0 });
      this.shown.delete(id);
    }
    clearTimeout(this.lease);
    this.lease = undefined;
    if (sessions.some((s) => s.running)) {
      // aided gone: no window keeps showing a turn nobody runs.
      this.lease = setTimeout(() => void this.show([]).catch(() => {}), SHOW_LEASE_MS);
      this.lease.unref?.();
    }
    return { shown: this.shown.size };
  }

  close() {
    clearTimeout(this.lease);
    this.lease = undefined;
  }

  async options(sessionId: string): Promise<SessionOptions> {
    const llm = this.get<Llm>("llm");
    const presets = this.get<PermissionPresets>("permissionPresets");
    const models: SessionOptions["models"] = [];
    for (const p of llm?.listProviders() ?? []) {
      let list: { id: string; name?: string }[] = [];
      try {
        list = await llm!.listModels(p.id);
      } catch {
        continue; // a provider DSH can't list now (no key, offline): left out, as DSH's own picker does
      }
      for (const m of list) {
        let efforts: string[] = [];
        try {
          efforts = ((await llm!.resolveModelInfo(p.id, m.id)).reasoning?.efforts ?? []).map((e) => e.id);
        } catch {
          // its efforts not known: the model's default only
        }
        models.push({ provider: p.id, providerName: p.name || p.id, model: m.id, modelName: m.name || m.id, efforts });
      }
    }
    const permissions = (presets?.catalog().options ?? [])
      .filter((o) => o.value !== "custom")
      .map((o) => ({ id: o.value, name: o.name || o.value, description: o.description ?? "" }));
    const current: SessionOptions["current"] = {};
    const agent = this.agents()?.get(sessionId);
    if (agent?.session !== undefined) {
      const next = this.modelSelection(agent.session);
      if (next) current.model = { provider: next.provider, model: next.model, effort: next.reasoningEffort ?? "" };
      const perm = presets?.current(agent.session);
      if (perm) current.permission = perm;
    }
    return { models, permissions, current };
  }

  /** Sets the model and permission preset selections name on the session, as DSH's own pickers do (and Agents Anywhere). */
  private async select(sessionId: string, sel: Selections, signal: AbortSignal) {
    const controller = this.controller()!;
    if (typeof controller.resolveAgent !== "function") throw new BridgeError("unavailable", "this DSH can't set a session's model or permissions from a plugin");
    const found = await controller.resolveAgent(sessionId);
    if ("error" in found) throw new BridgeError("not-found", "DSH could not open this session to set its model or permissions");
    const agent = found.agent;
    signal.throwIfAborted();
    if (sel.model) {
      const llm = this.get<Llm>("llm");
      if (!llm || typeof controller.selectModel !== "function") throw new BridgeError("unavailable", "this DSH has no model service a plugin can use");
      const want = { provider: sel.model.provider, model: sel.model.model, ...(sel.model.effort ? { reasoningEffort: sel.model.effort } : {}) };
      try {
        await llm.resolveCallConfig(want);
      } catch {
        throw new BridgeError("bad-request", `DSH does not offer ${sel.model.provider}/${sel.model.model}${sel.model.effort ? ` (${sel.model.effort})` : ""}`);
      }
      const now = this.modelSelection(agent.session);
      if (!now || now.provider !== want.provider || now.model !== want.model || (now.reasoningEffort ?? "") !== (sel.model.effort ?? "")) {
        await controller.selectModel({ sessionId, ...want });
      }
    }
    if (sel.permission) {
      const presets = this.get<PermissionPresets>("permissionPresets");
      if (!presets || !presets.names.includes(sel.permission) || sel.permission === "custom") throw new BridgeError("bad-request", `DSH has no permission preset ${sel.permission}`);
      if (presets.current(agent.session) !== sel.permission) {
        const commands = this.get<Commands>("commands");
        if (!commands?.find(agent, "permission")) throw new BridgeError("unavailable", "this session has no /permission command");
        const r = await commands.execute(agent, `/permission ${sel.permission}`, [], signal);
        // 0.3.0 says why (a veto's reason) in the result's text.
        if (r?.result.kind !== "success") throw new BridgeError("failed", `DSH did not switch the permission preset to ${sel.permission}${r?.result.text ? `: ${r.result.text}` : ""}`);
      }
    }
  }

  async prompt(sessionId: string, requestId: string, text: string, signal: AbortSignal, selections?: Selections) {
    const controller = this.controller();
    if (!controller) throw new BridgeError("unavailable", "this DSH has no session controller (a profile without the Web/Desktop surface)");
    if (selections?.model || selections?.permission) {
      try {
        await this.select(sessionId, selections, signal);
      } catch (e) {
        if (signal.aborted) throw new BridgeError("timeout", "DSH did not take the model or permissions in time");
        throw e instanceof BridgeError ? e : new BridgeError(dshCode(e), dshMessage(e));
      }
    }
    try {
      await controller.prompt({ sessionId, requestId, mode: "queue", content: [{ type: "text", text }] }, signal);
    } catch (e) {
      if (signal.aborted) throw new BridgeError("timeout", "DSH did not accept the message in time");
      throw new BridgeError(dshCode(e), dshMessage(e));
    }
    // Written through now, as DSH's own window does after a prompt.
    const agent = this.agents()?.get(sessionId);
    const sessions = this.ctx.get("sessions") as Sessions | undefined;
    if (agent?.session !== undefined && typeof sessions?.flush === "function") {
      await sessions.flush(agent.session).catch(() => {});
    }
  }

  cancel(sessionId: string) {
    const agent = this.agents()?.get(sessionId);
    if (!agent) return false;
    agent.cancel({ kind: "user" });
    return true;
  }
}

// DSH's remote errors carry a code such as session/agent-busy or
// session/not-found; anything else is just "failed".
function dshCode(e: unknown): string {
  const code = typeof e === "object" && e !== null ? (e as { code?: unknown }).code : undefined;
  if (typeof code !== "string") return "failed";
  if (code.endsWith("not-found")) return "not-found";
  if (code.endsWith("agent-busy")) return "busy";
  if (code.endsWith("writer-held") || code.endsWith("owned")) return "held";
  return "failed";
}

function dshMessage(e: unknown): string {
  const m = e instanceof Error ? e.message : String(e);
  const code = typeof e === "object" && e !== null ? (e as { code?: unknown }).code : undefined;
  return typeof code === "string" && !m.includes(code) ? `${code}: ${m}` : m;
}
