// What the bridge asks of the DSH Host it runs in, through the services DSH
// itself exposes in-process (the same ones Agents Anywhere's bridge calls):
// the session controller's prompt, in queue or steer mode, and updateQueue,
// which changes what waits in the live Agent's inbox; the live Agent's
// cancel; and the workspace registry's attachSession, which puts a session
// an older Aide started in a DSH process of its own in DSH Desktop's sidebar
// (工单 #279), and its archiveSession and unarchiveSession, which archive one
// as Aide does. The sessions Aide runs in this Host are native.ts's. Nothing
// here writes DSH's files but discard, and nothing takes a session's write
// lock behind DSH's back: a prompt goes to the Host that owns the session, as
// one typed in its own window would.
//
// discard (工单 #317) deletes a session Aide made that never got a message.
// Before 0.4.0 DSH has no call for it, and 0.4.0's deleteSession closes a
// session that is open and deletes it whatever it holds. So discard removes
// the session's files itself, under the write lock DSH's own session store
// gives it: DSH refuses the lock while the session is open anywhere, and
// can't open it meanwhile.
//
// Checked against DSH 0.2.2-rc.5 and 0.3.0-rc.2 (工单 #279): every service
// below has the same shape in both, but sessionProjections.snapshot, which
// 0.3.0 keeps as a deprecated name of getProjections. The archive set and
// its errors (by name) are the same in 0.2.2-rc.1 and 0.3.0-rc.2. In
// 0.4.0-rc.1 a workspace names an environment, which has its folder, and a
// session is in one workspace, whichever folder that is for.

import { readdir, rm, rmdir } from "node:fs/promises";
import { join } from "node:path";

/** The parts of a Cordis context the bridge uses. */
export interface DshContext {
  get(name: string): unknown;
  /** Cordis's event bus: follows an event until the function it returns is called. */
  on?(name: string, listener: (...args: never[]) => unknown, options?: object): unknown;
}

/** A message's content as DSH takes it. */
export type PromptPart = { type: "text"; text: string } | { type: "image"; mediaType: string; data: string };

interface SessionController {
  prompt(request: { sessionId: string; requestId: string; mode: "queue" | "steer"; content: PromptPart[] }, signal: AbortSignal): Promise<unknown>;
  resolveAgent?(sessionId: string): Promise<{ agent: Agent } | { error: unknown }>;
  // The same in 0.2.2, 0.3.0 and 0.4.0; steer only for one that waits for the next turn, while one runs.
  updateQueue?(request: { sessionId: string; itemId: string; action: QueueAction }): Promise<unknown>;
  // Since 0.4.0: an idle session goes on with what waits.
  resumeQueue?(request: { sessionId: string }): Promise<unknown>;
  selectModel?(request: { sessionId: string; provider: string; model: string; reasoningEffort?: string }): Promise<unknown>;
}

type QueueAction = { kind: "edit"; content: { type: "text"; text: string }[] } | { kind: "steer" } | { kind: "remove" };

export interface Agent {
  id?: string;
  status?: string;
  session?: unknown;
  /** What it has not taken yet: at its next step (steered into the turn), or as the next turn. */
  inbox?: { nextTurn: readonly InboxMessage[]; nextStep: readonly InboxMessage[] };
  followup?(message: InboxMessage): void;
  /** keepInbox: what waits stays, as with DSH's own stop button; without it, it is thrown away. */
  cancel(reason: { kind: "user" }, options?: { keepInbox?: boolean }): unknown;
}

interface InboxMessage {
  readonly id: string;
  readonly content: readonly { type: string; text?: string }[];
  readonly source: { kind: string; rpcId?: string };
}

/** Where a prompt went: into the turn that runs, or to wait for one of its own (at once when none runs). */
export type Mode = "queue" | "steer";

/** A message the session has not taken yet. */
export interface Queued {
  id: string;
  /** The request id it came with ("": none). */
  requestId: string;
  text: string;
  /** What it holds besides words, by DSH's name for it: "image", "file". */
  parts: string[];
  /** Into the turn that runs, at its next step; false: waiting for a turn. */
  steering: boolean;
}

export type QueueChange = { kind: "edit"; text: string } | { kind: "send" } | { kind: "remove" };

// DSH's model service, permission presets, commands and projections, as Agents Anywhere's bridge uses them.
export interface Llm {
  listProviders(): { id: string; name?: string }[];
  listModels(provider: string): Promise<{ id: string; name?: string }[]>;
  resolveModelInfo(provider: string, model: string): Promise<{ reasoning?: { efforts?: { id: string; name?: string }[]; defaultEffort?: string } }>;
  resolveCallConfig(selection: { provider: string; model: string; reasoningEffort?: string }): Promise<unknown>;
}

export interface PermissionPresets {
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

/** A picture that goes with a message, for the session's model to see: base64. */
export interface Image {
  mediaType: string;
  data: string;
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
  isSeeded?: boolean;
}

interface SessionPersistence {
  stat(id: string): Promise<{ header: SessionHeader } | undefined>;
  // "write" takes the session's write lock, until close; SessionAlreadyOwnedError
  // while it is open here or in another DSH process.
  open?(id: string, access: "read" | "write"): Promise<SessionHandle>;
}

interface SessionHandle {
  readonly header: SessionHeader;
  read(offset?: number, length?: number): Promise<{ events: readonly LogEvent[] }>;
  close(): Promise<void>;
}

interface LogEvent {
  type: string;
  data?: { name?: string; inserted?: { source?: { kind?: string } }[] };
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
  list?(): readonly Workspace[];
  // Since 0.4.0: the workspace a session is in, and the folders of workspaces.
  resolveBySession?(sessionId: string): Workspace | undefined;
  readonly environments?: { mainDirectory(id: string): string };
}

export interface Workspace {
  readonly id: string;
  /** Its folder; since 0.4.0 its default environment has it instead. */
  readonly path?: string;
  readonly defaultEnvironmentId?: string;
  readonly title?: string;
  readonly sessionIds: readonly string[];
  attachSession(sessionId: string): Promise<void>;
  detachSession?(sessionId: string): Promise<void>;
}

/** Where attach put a session: its workspace, whether that was made for it, whether the session was new to it. */
export interface Attached {
  workspaceId: string;
  path: string;
  title: string;
  created: boolean;
  added: boolean;
}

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
  /**
   * Puts text, with images, in the session, after setting what selections name: queued as the next message (a new turn
   * when idle), or, mode "steer", into the turn that runs. Which it was: "queue" when none runs.
   */
  prompt(sessionId: string, requestId: string, text: string, signal: AbortSignal, selections?: Selections, images?: Image[], mode?: Mode): Promise<Mode>;
  /** What the session has not taken yet, in the order it will (none when no Agent runs it here), and whether a turn runs. */
  queue(sessionId: string): { items: Queued[]; running: boolean };
  /**
   * Changes one of them: its words, sent now (into the turn that runs; when none does, DSH goes on with what waits), or
   * taken back. "not-found" when DSH took it meanwhile.
   */
  changeQueue(sessionId: string, itemId: string, change: QueueChange): Promise<void>;
  /** The models and permission presets the session may be set to, and its own. */
  options(sessionId: string): Promise<SessionOptions>;
  /** Stops the session's current turn, what waits kept; false when no Agent runs it here. */
  cancel(sessionId: string): boolean;
  /**
   * Puts a session another DSH process wrote (Aide's, through `dsh --profile
   * acp`) in DSH Desktop's sidebar: in the workspace of the folder it works
   * in, made (named title) when there is none, as DSH's own first start
   * groups its history.
   */
  attach(sessionId: string, title?: string): Promise<Attached>;
  /**
   * Archives a session in DSH Desktop's sidebar, or brings it back (archived
   * false), through DSH's own workspace registry, so DSH writes its own
   * workspace file. changed: false when it already was so.
   */
  archive(sessionId: string, archived: boolean): Promise<{ archived: boolean; changed: boolean }>;
  /**
   * Deletes a session that never got a message, and its place in the
   * sidebar. Refused: "used", it got one, or holds anything but the settings
   * a session is made with; "busy", DSH has it open (it stays open until
   * DSH restarts); "not-found".
   */
  discard(sessionId: string): Promise<void>;
}

// What DSH writes in a session's log before its first message: how it is set
// up, and the /permission command Aide sets it with. An event not named here
// (a newer DSH's too) makes it a session in use.
const SETUP = new Set(["agent-preset/selected", "approval/policy", "command/done", "model/selection", "permission/preset", "sandbox/mode", "session/title"]);
// More than a session never used has.
const MAX_SETUP = 100;

function isSetup({ type, data }: LogEvent): boolean {
  if (type === "command/run") return data?.name === "permission";
  // DSH's own note to the model of the approval policy that command set.
  if (type === "agent/inbox/spliced") return data?.inserted?.every((m) => m.source?.kind === "user-approval") === true;
  return SETUP.has(type);
}

// The files of a session's folder (@deepseek-ai/dsh-session-persistence-jsonl).
const LOG_FILE = /^session(\.v\d+)?\.jsonl(\.zstd)?$/;
const LOCK_FILE = "session.lock";

/** The Host as DSH's own services give it. */
export class DshHost implements Host {
  private readonly ctx: DshContext;
  /** DSH's own folder (DSH_HOME). */
  private readonly home: string;
  constructor(ctx: DshContext, home: string) {
    this.ctx = ctx;
    this.home = home;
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

  /** The workspace of the folder cwd, made (named title) when there is none. */
  async workspaceFor(cwd: string, title?: string): Promise<{ ws: Workspace; created: boolean }> {
    const registry = this.get<WorkspaceRegistry>("workspaceRegistry");
    if (typeof registry?.resolveByPath !== "function" || typeof registry.create !== "function") {
      throw new BridgeError("unavailable", "this DSH keeps no workspaces (not DSH Desktop's profile?)");
    }
    let ws: Workspace | undefined;
    try {
      ws = await registry.resolveByPath(cwd);
    } catch (e) {
      // The folder is gone (a worktree removed): no workspace can take the session.
      throw new BridgeError("gone", `the session's folder ${cwd} is gone: ${dshMessage(e)}`);
    }
    if (ws) return { ws, created: false };
    try {
      return { ws: await registry.create(cwd, title || undefined), created: true };
    } catch (e) {
      throw new BridgeError("failed", `DSH did not make a workspace for ${cwd}: ${dshMessage(e)}`);
    }
  }

  async attach(sessionId: string, title?: string): Promise<Attached> {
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
    const registry = this.get<WorkspaceRegistry>("workspaceRegistry");
    // Where the owner moved it, it stays: DSH 0.4.0 takes it in no other.
    const owner = registry?.resolveBySession?.(sessionId);
    const { ws, created } = owner ? { ws: owner, created: false } : await this.workspaceFor(header.cwd, title);
    const path = ws.path ?? registry?.environments?.mainDirectory(ws.defaultEnvironmentId ?? "") ?? "";
    const added = !ws.sessionIds.includes(sessionId);
    try {
      await ws.attachSession(sessionId);
    } catch (e) {
      throw new BridgeError("failed", `DSH did not put the session in the workspace ${path}: ${dshMessage(e)}`);
    }
    return { workspaceId: ws.id, path, title: ws.title ?? "", created, added };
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

  async discard(sessionId: string) {
    const persistence = this.get<SessionPersistence>("sessionPersistence");
    const registry = this.get<WorkspaceRegistry>("workspaceRegistry");
    if (typeof persistence?.open !== "function" || typeof registry?.list !== "function") throw new BridgeError("unavailable", "this DSH has no session store a plugin can use");
    // Also the name of its folder, which such an id is as it stands.
    if (!/^[A-Za-z0-9_-]+$/.test(sessionId)) throw new BridgeError("bad-request", "bad sessionId");
    const live = this.agents()?.get(sessionId);
    if (live) {
      const { log } = (live.session ?? {}) as { log?: readonly LogEvent[] };
      if (log?.some((e) => e.type === "turn/start")) throw new BridgeError("used", "the session is in use");
      throw new BridgeError("busy", "DSH has the session open");
    }
    let log: SessionHandle;
    try {
      log = await persistence.open(sessionId, "write");
    } catch (e) {
      const name = e instanceof Error ? e.name : "";
      if (name === "SessionPersistenceNotFoundError") throw new BridgeError("not-found", dshMessage(e));
      if (name === "SessionAlreadyOwnedError") throw new BridgeError("busy", dshMessage(e));
      throw new BridgeError("failed", `DSH did not open the session: ${dshMessage(e)}`);
    }
    let dir: string;
    try {
      const { events } = await log.read(0, MAX_SETUP);
      if (log.header.isSeeded || log.header.origin || events.length === MAX_SETUP || !events.every(isSetup)) throw new BridgeError("used", "the session is in use");
      const found = await this.sessionFolder(sessionId);
      if (!found) throw new BridgeError("failed", `the session's files are not in ${this.home}`);
      dir = found.dir;
      if (!found.files.every((f) => LOG_FILE.test(f) || f === LOCK_FILE)) throw new BridgeError("used", "the session's folder holds other files");
      if (registry.archivedSessionIds?.includes(sessionId)) await registry.unarchiveSession?.(sessionId);
      // Without its log it is no session to DSH: nothing opens it once the lock goes.
      for (const f of found.files) if (f !== LOCK_FILE) await rm(join(dir, f));
    } finally {
      await log.close();
    }
    await rm(join(dir, LOCK_FILE), { force: true });
    await rmdir(dir);
    await rm(join(this.home, "storages", "session_projcache", "sessions", `${sessionId}.json`), { force: true });
    for (const ws of registry.list()) if (ws.sessionIds.includes(sessionId)) await ws.detachSession?.(sessionId);
  }

  private async sessionFolder(sessionId: string): Promise<{ dir: string; files: string[] } | undefined> {
    const root = join(this.home, "sessions");
    for (const project of await readdir(root)) {
      const dir = join(root, project, sessionId);
      const files = await readdir(dir).catch(() => []);
      if (files.some((f) => LOG_FILE.test(f))) return { dir, files };
    }
    return undefined;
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
    if (sel.permission) await this.setPermission(agent, sel.permission, signal);
  }

  /** Sets the session's permission preset as DSH's own picker does, where it has another. */
  async setPermission(agent: Agent, permission: string, signal: AbortSignal) {
    const presets = this.get<PermissionPresets>("permissionPresets");
    if (!presets || !presets.names.includes(permission) || permission === "custom") throw new BridgeError("bad-request", `DSH has no permission preset ${permission}`);
    if (presets.current(agent.session) === permission) return;
    const commands = this.get<Commands>("commands");
    if (!commands?.find(agent, "permission")) throw new BridgeError("unavailable", "this session has no /permission command");
    const r = await commands.execute(agent, `/permission ${permission}`, [], signal);
    // 0.3.0 says why (a veto's reason) in the result's text.
    if (r?.result.kind !== "success") throw new BridgeError("failed", `DSH did not switch the permission preset to ${permission}${r?.result.text ? `: ${r.result.text}` : ""}`);
  }

  async prompt(sessionId: string, requestId: string, text: string, signal: AbortSignal, selections?: Selections, images: Image[] = [], mode: Mode = "queue"): Promise<Mode> {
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
      // DSH refuses an image for a model that takes none, and says so.
      const content: PromptPart[] = [{ type: "text", text }, ...images.map((i): PromptPart => ({ type: "image", mediaType: i.mediaType, data: i.data }))];
      if (mode === "steer" && this.agents()?.get(sessionId)?.status !== "running") mode = "queue";
      await controller.prompt({ sessionId, requestId, mode, content }, signal);
    } catch (e) {
      if (signal.aborted) throw new BridgeError("timeout", "DSH did not accept the message in time");
      throw new BridgeError(dshCode(e), dshMessage(e));
    }
    await this.flush(this.agents()?.get(sessionId));
    return mode;
  }

  /** The session's log written through now, as DSH's own window does after a prompt. */
  private async flush(agent: Agent | undefined) {
    const sessions = this.ctx.get("sessions") as Sessions | undefined;
    if (agent?.session !== undefined && typeof sessions?.flush === "function") {
      await sessions.flush(agent.session).catch(() => {});
    }
  }

  queue(sessionId: string) {
    const agent = this.agents()?.get(sessionId);
    // What DSH itself leaves for the agent (a subagent's result, say) is no message of anyone's.
    const items = (messages: readonly InboxMessage[] | undefined, steering: boolean): Queued[] =>
      (messages ?? [])
        .filter((m) => m.source.kind === "user" && m.content.length > 0)
        .map((m) => ({
          id: m.id,
          requestId: m.source.rpcId ?? "",
          text: m.content.flatMap((c) => (c.type === "text" ? [c.text ?? ""] : [])).join("\n"),
          parts: m.content.flatMap((c) => (c.type === "text" ? [] : [c.type])),
          steering,
        }));
    return { items: [...items(agent?.inbox?.nextStep, true), ...items(agent?.inbox?.nextTurn, false)], running: agent?.status === "running" };
  }

  async changeQueue(sessionId: string, itemId: string, change: QueueChange) {
    const controller = this.controller();
    if (typeof controller?.updateQueue !== "function") throw new BridgeError("unavailable", "this DSH does not let a plugin change its queue");
    const agent = this.agents()?.get(sessionId);
    if (!agent) throw new BridgeError("not-found", "DSH does not have the session open");
    const update = (action: QueueAction) => controller.updateQueue!({ sessionId, itemId, action });
    try {
      if (change.kind === "edit") {
        // DSH would put the words in place of all it holds.
        if ([...(agent.inbox?.nextStep ?? []), ...(agent.inbox?.nextTurn ?? [])].some((m) => m.id === itemId && m.content.some((c) => c.type !== "text"))) throw new BridgeError("bad-request", "a message with files can't be edited");
        await update({ kind: "edit", content: [{ type: "text", text: change.text }] });
      } else if (change.kind === "remove") await update({ kind: "remove" });
      else if (agent.status !== "running") await this.resume(controller, agent, sessionId, itemId);
      else if (!agent.inbox?.nextStep.some((m) => m.id === itemId)) await update({ kind: "steer" }); // else it goes there already
    } catch (e) {
      throw e instanceof BridgeError ? e : new BridgeError(dshCode(e), dshMessage(e));
    }
    await this.flush(agent);
  }

  /** An idle session (its turn was stopped) goes on with what waits. */
  private async resume(controller: SessionController, agent: Agent, sessionId: string, itemId: string) {
    const message = [...(agent.inbox?.nextStep ?? []), ...(agent.inbox?.nextTurn ?? [])].find((m) => m.id === itemId);
    if (!message) throw new BridgeError("not-found", "DSH already took the message");
    if (typeof controller.resumeQueue === "function") return void (await controller.resumeQueue({ sessionId }));
    // Before 0.4.0 nothing but a message wakes it: this one, put in again.
    if (typeof agent.followup !== "function") throw new BridgeError("unavailable", "this DSH does not let a plugin send what waits");
    await controller.updateQueue!({ sessionId, itemId, action: { kind: "remove" } });
    agent.followup(message);
  }

  cancel(sessionId: string) {
    const agent = this.agents()?.get(sessionId);
    if (!agent) return false;
    agent.cancel({ kind: "user" }, { keepInbox: true });
    return true;
  }
}

function codeOf(e: unknown): unknown {
  return typeof e === "object" && e !== null ? (e as { code?: unknown }).code : undefined;
}

// DSH's remote errors carry a code such as session/agent-busy or
// session/not-found; anything else is just "failed".
export function dshCode(e: unknown): string {
  const code = codeOf(e);
  if (typeof code !== "string") return "failed";
  if (code.endsWith("not-found")) return "not-found";
  if (code.endsWith("agent-busy")) return "busy";
  if (code.endsWith("writer-held") || code.endsWith("owned")) return "held";
  return "failed";
}

export function dshMessage(e: unknown): string {
  const m = e instanceof Error ? e.message : String(e);
  const code = codeOf(e);
  return typeof code === "string" && !m.includes(code) ? `${code}: ${m}` : m;
}
