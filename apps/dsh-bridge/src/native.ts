// Aide's sessions as DSH's own (工单 #303). aided runs each DSH session over
// ACP; on this connection the agent it talks to is the DSH Host itself, not
// a `dsh --profile acp` process of its own. The Host's session controller
// makes the session and takes its messages, DSH's model service, permission
// presets and title service set it up, and what aided hears of it (output,
// turns, approvals, questions) is what the Host's own events say. So DSH
// Desktop lists it, shows it at work and continues it as any session of its
// own, with nothing told to its windows by Aide.
//
// One JSON-RPC 2.0 message per line, as ACP over stdio has it. Beyond ACP
// (docs/dsh-takeover.md §2.4): session/new's _meta.aide {title,
// workspaceTitle, sessionId: the id to make it under, which aided has noted
// first}; _aide/steer and _aide/set_title; and the notification
// _aide/turn, a turn aided did not ask for (the owner went on with the
// session in DSH Desktop) starting and ending.
//
// What the Host's events become follows DSH's own ACP bridge
// (@deepseek-ai/dsh-acp, read in 0.3.0-rc.4), so aided reads the same
// either way.

import { createHash, randomUUID } from "node:crypto";
import { realpath } from "node:fs/promises";
import { isAbsolute } from "node:path";
import { type Agent, BridgeError, type DshContext, type DshHost, type Llm, type PermissionPresets, type PromptPart, dshCode, dshMessage } from "./host.ts";

/** A session's live Agent, as far as running one needs it (@deepseek-ai/dsh-agent). */
interface NativeAgent extends Agent {
  readonly id: string;
  readonly status: "idle" | "running";
  readonly session: NativeSession;
  readonly model: { current(): Selection | undefined; select(s: Selection): void };
  readonly inbox: { nextTurn: readonly UserMessage[]; nextStep: readonly UserMessage[] };
  readonly ctx: { plugin(plugin: unknown, config: unknown): PromiseLike<unknown> & { dispose(): unknown } };
  whenIdle(): Promise<void>;
}

interface NativeSession {
  readonly id: string;
  readonly seq: number;
  readonly header: { cwd?: string };
  requestContext?(): { contextWindow?: number } | undefined;
}

interface Selection {
  provider: string;
  model: string;
  reasoningEffort?: string;
}

interface Block {
  type: string;
  text?: string;
}

interface UserMessage {
  id: string;
  content: readonly Block[];
  source: { kind: string; rpcId?: string };
}


interface Controller {
  create?(r: { workspaceId: string; sessionId?: string }): Promise<{ sessionId: string }>;
  resolveAgent?(id: string): Promise<{ agent: NativeAgent } | { error: unknown }>;
  prompt(r: { sessionId: string; requestId: string; mode: "queue" | "steer"; content: PromptPart[] }, signal: AbortSignal): Promise<unknown>;
  cancel(r: { sessionId: string }): unknown;
  updateQueue(r: { sessionId: string; itemId: string; action: { kind: "remove" } }): Promise<unknown>;
  rename(r: { sessionId: string; title: string }): Promise<unknown>;
}

interface SessionEvent {
  type: string;
  data: {
    turn?: number;
    reason?: { kind: string; reason?: { kind: string }; error?: { message: string } };
    message?: { id: string; content: readonly Block[]; toolCallId?: string; isError?: boolean };
    usage?: unknown;
    callId?: string;
    name?: string;
    arguments?: string;
  };
}

interface Question {
  id: string;
  question: string;
  detail?: string;
  header?: string;
  options?: { label: string; description?: string }[];
  multiSelect?: boolean;
}

/** A turn's end in ACP's terms: its stop reason, or why it failed. */
type Outcome = { stopReason: string } | { error: string };

/** The turn aided asked for, or (asked false) one it did not. */
interface Run {
  asked: boolean;
  /** The request ids of its messages: the prompt's, and those steered in. */
  ids: Set<string>;
  turn: number | undefined;
  end: SessionEvent["data"]["reason"];
  failed: string | undefined;
  cancelled: boolean;
  abort: AbortController;
  /** Resolves once a cancelled run is over. */
  stopped: PromiseWithResolvers<void>;
}

interface Open {
  agent: NativeAgent;
  mcp: { dispose(): unknown }[];
  run: Run | undefined;
}

interface McpServer {
  name: string;
  command: string;
  args?: string[];
  env?: { name: string; value: string }[];
}

const JSONRPC = "2.0";
const CODE_PARSE = -32700;
const CODE_METHOD = -32601;
const CODE_PARAMS = -32602;
const CODE_INTERNAL = -32603;
const CODE_NOT_FOUND = -32002;
// How Aide's messages are told from the owner's own in DSH's log
// (dshnative.RequestPrefix).
const REQUEST_PREFIX = "aide-";

/** A turn DSH closed under: aided reads it as its agent gone, with the session kept (classify). */
const CLOSED = "DSH stopped before the turn ended";

class RpcError extends Error {
  readonly rpc: number;
  constructor(rpc: number, message: string) {
    super(message);
    this.rpc = rpc;
  }
}

/** DSH's MCP client, as the Host resolves it for a plugin. */
const loadMcpClient = (): Promise<unknown> => import("@deepseek-ai/dsh-mcp-client" as string);

/** The sessions aided has open over the bridge, each on one connection. */
export class NativeSessions {
  readonly ctx: DshContext;
  readonly host: DshHost;
  readonly version: string;
  readonly loadMcp: () => Promise<unknown>;
  private readonly open = new Map<string, NativeConnection>();

  constructor(ctx: DshContext, host: DshHost, version: string, loadMcp = loadMcpClient) {
    this.ctx = ctx;
    this.host = host;
    this.version = version;
    this.loadMcp = loadMcp;
  }

  /** Whether this Host can run Aide's sessions: DSH Desktop's services, and events to follow. */
  available(): boolean {
    const c = this.ctx.get("sessionController") as Controller | undefined;
    return typeof c?.create === "function" && typeof c.resolveAgent === "function" && typeof this.ctx.on === "function" && this.ctx.get("workspaceRegistry") !== undefined;
  }

  connect(send: (message: object) => void): NativeConnection {
    return new NativeConnection(this, send);
  }

  /** c has the session from now on; the connection that had it (one aided let go) is done with it first. */
  async take(id: string, c: NativeConnection) {
    const before = this.open.get(id);
    this.open.set(id, c);
    if (before && before !== c) await before.close();
  }

  release(id: string, c: NativeConnection) {
    if (this.open.get(id) === c) this.open.delete(id);
  }
}

/** aided's end of one session: an ACP agent whose work the Host does. */
export class NativeConnection {
  private readonly all: NativeSessions;
  private readonly send: (message: object) => void;
  private readonly listening: (() => unknown)[] = [];
  private readonly asked = new Map<number, { resolve(v: unknown): void; reject(e: Error): void }>();
  private nextId = 0;
  private open: Open | undefined;
  /** What aided is told of the session goes out in the order it happened. */
  private tail: Promise<void> = Promise.resolve();
  private closing: Promise<void> | undefined;

  constructor(all: NativeSessions, send: (message: object) => void) {
    this.all = all;
    this.send = send;
  }

  private get<T>(name: string): T | undefined {
    return (this.all.ctx.get(name) ?? undefined) as T | undefined;
  }

  private controller(): Controller {
    return this.get<Controller>("sessionController")!;
  }

  /** One message from aided. */
  receive(line: string) {
    let m: { id?: unknown; method?: string; params?: Record<string, unknown>; result?: unknown; error?: { message?: string } };
    try {
      m = JSON.parse(line);
    } catch {
      return this.send({ jsonrpc: JSONRPC, id: null, error: { code: CODE_PARSE, message: "not JSON" } });
    }
    if (m.method === undefined) {
      const wait = this.asked.get(m.id as number);
      this.asked.delete(m.id as number);
      if (m.error) wait?.reject(new Error(m.error.message ?? "refused"));
      else wait?.resolve(m.result);
      return;
    }
    const { id } = m;
    this.call(m.method, m.params ?? {}).then(
      (result) => id !== undefined && this.send({ jsonrpc: JSONRPC, id, result: result ?? {} }),
      (e: unknown) => {
        const code = e instanceof RpcError ? e.rpc : (e instanceof BridgeError ? e.code : dshCode(e)) === "not-found" ? CODE_NOT_FOUND : CODE_INTERNAL;
        if (id !== undefined) this.send({ jsonrpc: JSONRPC, id, error: { code, message: dshMessage(e) } });
      },
    );
  }

  private async call(method: string, p: Record<string, unknown>): Promise<unknown> {
    if (this.closing) throw new RpcError(CODE_INTERNAL, "the session is closing");
    switch (method) {
      case "initialize":
        return {
          protocolVersion: 1,
          agentInfo: { name: "aide-dsh-bridge", version: this.all.version },
          // DSH refuses an image for a model that takes none, and says so.
          agentCapabilities: { promptCapabilities: { image: true, audio: false }, sessionCapabilities: { close: {}, resume: {} } },
          authMethods: [],
        };
      case "session/new":
        return await this.create(p);
      case "session/resume":
        return { configOptions: await this.attach(String(p.sessionId), p) };
      case "session/set_config_option": {
        const { agent } = this.session(p);
        await this.setOption(agent, String(p.configId), p.value);
        return { configOptions: await this.options(agent) };
      }
      case "session/prompt":
        return await this.prompt(this.session(p), contentOf(p.prompt));
      case "_aide/steer":
        return await this.steer(this.session(p), contentOf(p.prompt));
      case "_aide/set_title":
        return await this.controller().rename({ sessionId: this.session(p).agent.id, title: String(p.title) });
      case "session/cancel":
        return await this.cancel(this.session(p));
      case "session/close":
        return await this.close();
      default:
        throw new RpcError(CODE_METHOD, `no method ${method}`);
    }
  }

  private session(p: Record<string, unknown>): Open {
    if (!this.open || this.open.agent.id !== p.sessionId) throw new RpcError(CODE_PARAMS, `no session ${String(p.sessionId)} on this connection`);
    return this.open;
  }

  private async create(p: Record<string, unknown>) {
    const aide = (p._meta as { aide?: { title?: unknown; workspaceTitle?: unknown; sessionId?: unknown } } | undefined)?.aide;
    // Made in the folder's workspace, where DSH's session controller attaches
    // it: there from the start, not placed afterwards.
    const { ws } = await this.all.host.workspaceFor(cwdOf(p), typeof aide?.workspaceTitle === "string" ? aide.workspaceTitle : undefined);
    const { sessionId } = await this.controller().create!({ workspaceId: ws.id, ...(typeof aide?.sessionId === "string" ? { sessionId: aide.sessionId } : {}) });
    const configOptions = await this.attach(sessionId, p);
    if (typeof aide?.title === "string" && aide.title.trim() !== "") {
      await this.controller()
        .rename({ sessionId, title: aide.title })
        .catch((e: unknown) => console.warn(`[aide-dsh-bridge] title not set: ${dshMessage(e)}`));
    }
    return { sessionId, configOptions };
  }

  /** Takes the session: its live Agent (DSH restores one not open), its MCP servers, its events. */
  private async attach(id: string, p: Record<string, unknown>) {
    if (this.open) throw new RpcError(CODE_PARAMS, "this connection has a session already");
    const cwd = cwdOf(p);
    const found = await this.controller().resolveAgent!(id);
    if ("error" in found) throw found.error;
    const { agent } = found;
    if (!(await sameFolder(agent.session.header.cwd, cwd))) throw new RpcError(CODE_PARAMS, `the session works in ${agent.session.header.cwd ?? "no folder"}, not ${cwd}`);
    await this.all.take(id, this);
    const open: Open = { agent, mcp: [], run: undefined };
    this.open = open;
    try {
      await this.mountMcp(open, (p.mcpServers ?? []) as McpServer[]);
      this.listen(open);
      return await this.options(agent);
    } catch (e) {
      await this.close();
      throw e;
    }
  }

  /** Aide's tools for the session, in its Agent's own scope, while aided has it. */
  private async mountMcp(open: Open, servers: McpServer[]) {
    if (servers.length === 0) return;
    let client: { Config(c: object): object };
    try {
      client = (await this.all.loadMcp()) as typeof client;
    } catch (e) {
      throw new RpcError(CODE_INTERNAL, `DSH's MCP client, which Aide's tools in the session need, can't be loaded: ${dshMessage(e)}`);
    }
    for (const s of servers) {
      const mounted = open.agent.ctx.plugin(
        client,
        client.Config({
          transport: "stdio",
          serverName: serverName(s.name),
          command: s.command,
          args: s.args ?? [],
          env: Object.fromEntries((s.env ?? []).map((e) => [e.name, e.value])),
          cwd: open.agent.session.header.cwd,
          failOnStartupError: true,
        }),
      );
      open.mcp.push(mounted);
      await mounted;
    }
  }

  // --- Settings ---------------------------------------------------------

  private async options(agent: NativeAgent): Promise<object[]> {
    const llm = this.get<Llm>("llm");
    const now = agent.model.current();
    const current = now ? modelValue(now) : "";
    const groups = await Promise.all(
      (llm?.listProviders() ?? []).map(async (p) => ({
        group: p.id,
        name: p.name || p.id,
        // One DSH can't list now is left out, as DSH's own picker does.
        options: (await llm!.listModels(p.id).catch(() => [])).map((m) => ({ value: modelValue({ provider: p.id, model: m.id }), name: m.name || m.id })),
      })),
    );
    if (now && !groups.some((g) => g.options.some((o) => o.value === current))) {
      groups.push({ group: now.provider, name: now.provider, options: [{ value: current, name: now.model }] });
    }
    const out: object[] = [{ id: "model", name: "Model", category: "model", type: "select", currentValue: current, options: groups.filter((g) => g.options.length > 0) }];
    const reasoning = now && (await llm?.resolveModelInfo(now.provider, now.model).catch(() => undefined))?.reasoning;
    if (reasoning) {
      out.push({
        id: "reasoning_effort",
        name: "Reasoning effort",
        category: "thought_level",
        type: "select",
        currentValue: now.reasoningEffort ?? reasoning.defaultEffort ?? "",
        options: [...(reasoning.defaultEffort === undefined ? [{ value: "", name: "Provider default" }] : []), ...(reasoning.efforts ?? []).map((e) => ({ value: e.id, name: e.name || e.id }))],
      });
    }
    const presets = this.get<PermissionPresets>("permissionPresets");
    if (presets) {
      out.push({
        id: "mode",
        name: "Permissions",
        category: "mode",
        type: "select",
        currentValue: presets.current(agent.session) ?? "",
        options: presets
          .catalog()
          .options.filter((o) => o.value !== "custom")
          .map((o) => ({ value: o.value, name: o.name || o.value })),
      });
    }
    return out;
  }

  /**
   * Sets one option and reads it back from DSH: one DSH did not keep fails,
   * as the model's gateway never says what it was asked for. The model goes
   * to the session's Agent, not through selectModel, which would also make
   * it the owner's default for new sessions.
   */
  private async setOption(agent: NativeAgent, option: string, value: unknown) {
    if (typeof value !== "string") throw new RpcError(CODE_PARAMS, `${option} takes a string`);
    if (option === "mode") {
      await this.all.host.setPermission(agent, value, new AbortController().signal);
      const kept = this.get<PermissionPresets>("permissionPresets")?.current(agent.session);
      if (kept !== value) throw new RpcError(CODE_INTERNAL, `DSH kept the permission preset ${kept ?? "(none)"}, not ${value}`);
      return;
    }
    let want: Selection;
    if (option === "model") {
      want = selectionOf(value);
    } else if (option === "reasoning_effort") {
      const now = agent.model.current();
      if (!now) throw new RpcError(CODE_PARAMS, "the session has no model yet");
      want = { provider: now.provider, model: now.model, ...(value ? { reasoningEffort: value } : {}) };
    } else {
      throw new RpcError(CODE_PARAMS, `no option ${option}`);
    }
    const llm = this.get<Llm>("llm");
    if (!llm) throw new RpcError(CODE_INTERNAL, "this DSH has no model service a plugin can use");
    try {
      await llm.resolveCallConfig(want);
    } catch (e) {
      throw new RpcError(CODE_PARAMS, `DSH does not offer it: ${dshMessage(e)}`);
    }
    agent.model.select(want);
    const kept = agent.model.current();
    if (!kept || modelValue(kept) !== modelValue(want) || (want.reasoningEffort && kept.reasoningEffort !== want.reasoningEffort)) {
      throw new RpcError(CODE_INTERNAL, `DSH kept ${kept ? `${modelValue(kept)} ${kept.reasoningEffort ?? ""}` : "no model"}, not ${modelValue(want)} ${want.reasoningEffort ?? ""}`);
    }
  }

  // --- Turns ------------------------------------------------------------

  private async prompt(open: Open, content: PromptPart[]): Promise<object> {
    if (open.run?.asked) throw new RpcError(CODE_PARAMS, "a turn is under way in this session");
    // One the owner began in DSH Desktop just now ends with this one's answer.
    const run = newRun(true);
    open.run = run;
    const requestId = REQUEST_PREFIX + randomUUID();
    run.ids.add(requestId);
    try {
      await this.controller().prompt({ sessionId: open.agent.id, requestId, mode: "queue", content }, run.abort.signal);
    } catch (e) {
      if (open.run === run) open.run = undefined;
      run.stopped.resolve();
      if (run.cancelled) return { stopReason: "cancelled" };
      throw new RpcError(CODE_INTERNAL, `prompt was not queued: ${dshMessage(e)}`);
    }
    if (run.cancelled) await this.stop(open, run); // it was on its way in
    const end = await this.over(open, run);
    if ("error" in end) throw new RpcError(CODE_INTERNAL, end.error);
    return end;
  }

  /** Into the turn under way, at its next step. Refused when none is: aided then sends it as the next. */
  private async steer(open: Open, content: PromptPart[]) {
    const { agent, run } = open;
    if (!run || run.cancelled || run.turn === undefined || agent.status !== "running") throw new RpcError(CODE_PARAMS, "no turn is under way to take it");
    const requestId = REQUEST_PREFIX + randomUUID();
    run.ids.add(requestId);
    await this.controller().prompt({ sessionId: agent.id, requestId, mode: "steer", content }, run.abort.signal);
  }

  private async cancel(open: Open) {
    const { run } = open;
    if (!run || run.cancelled) return;
    run.cancelled = true;
    run.abort.abort();
    await this.stop(open, run);
  }

  /** Stops run as DSH's own stop button does; what else is queued in the session (the owner's) stays. */
  private async stop({ agent }: Open, run: Run) {
    for (const m of [...agent.inbox.nextTurn, ...agent.inbox.nextStep]) {
      if (!run.ids.has(m.source.rpcId ?? "")) continue;
      await this.controller()
        .updateQueue({ sessionId: agent.id, itemId: m.id, action: { kind: "remove" } })
        .catch(() => {}); // taken meanwhile
    }
    if (run.turn === undefined) return run.stopped.resolve(); // it never began
    if (agent.status === "running") this.controller().cancel({ sessionId: agent.id });
    void agent.whenIdle().then(run.stopped.resolve, run.stopped.resolve);
  }

  /** Once run is over: the Agent idle, no subagent of it at work, and all it said sent. */
  private async over(open: Open, run: Run): Promise<Outcome> {
    const { agent } = open;
    const subagents = this.get<{ waitForTreeWork?(a: NativeAgent): Promise<boolean> }>("subagents");
    while (!run.cancelled) {
      await Promise.race([agent.whenIdle(), run.stopped.promise]);
      const { seq } = agent.session;
      const more = await Promise.race([subagents?.waitForTreeWork?.(agent), run.stopped.promise]);
      if (more || agent.status !== "idle" || agent.session.seq !== seq) continue;
      await this.tail;
      if (agent.status === "idle" && agent.session.seq === seq) break;
    }
    if (run.cancelled) await run.stopped.promise;
    await this.tail;
    if (open.run === run) open.run = undefined;
    if (run.cancelled) return { stopReason: "cancelled" };
    if (run.failed !== undefined) return { error: run.failed === CLOSED ? CLOSED : `turn failed: ${run.failed}` };
    switch (run.end?.kind) {
      case undefined:
      case "interrupted":
        return { stopReason: "cancelled" };
      case "aborted":
        // Not done, though DSH's own ACP bridge ends such a turn as one that is: stopped in a window, or DSH closing
        // under it (工单 #323).
        return run.end.reason?.kind === "disposed" ? { error: CLOSED } : { stopReason: "cancelled" };
      case "blocked":
        return { error: "turn failed: DSH blocked the message before the model saw it (a hook there, or a plugin)" };
      case "error":
        return { error: `turn failed: ${run.end.error?.message ?? "DSH did not say why"}` };
      case "max-tokens":
        return { stopReason: "max_tokens" };
      default:
        return { stopReason: "end_turn" };
    }
  }

  /** A turn aided did not ask for: told as it starts, and as it ends. */
  private begin(open: Open, turn: number | undefined, by: string) {
    const run = newRun(false);
    run.turn = turn;
    open.run = run;
    this.notify("_aide/turn", { state: "started", by });
    void this.over(open, run).then((end) => {
      // Not when a prompt came meanwhile: its answer ends both.
      if (!open.run && this.open === open) this.notify("_aide/turn", { state: "ended", ...end });
    });
  }

  // --- What the Host says -----------------------------------------------

  private listen(open: Open) {
    const { agent } = open;
    const on = (name: string, f: (...args: never[]) => unknown, options?: object) => {
      this.listening.push(this.all.ctx.on!(name, f, options) as () => unknown);
    };
    on("session/event", (session: NativeSession, e: SessionEvent) => {
      if (session === agent.session) this.event(open, e);
    });
    on("agent/inbox/claimed", (p: { agent: NativeAgent; message: UserMessage; turn: number }) => {
      if (p.agent !== agent) return;
      const { run } = open;
      if (!run) this.begin(open, p.turn, textOf(p.message.content));
      else if (!run.asked || run.ids.has(p.message.source.rpcId ?? "")) run.turn = p.turn;
    });
    on("agent/error", (p: { agent: NativeAgent; error: unknown }) => {
      if (p.agent === agent && open.run?.turn !== undefined) open.run.failed = dshMessage(p.error);
    });
    on("agent/disposed", (p: { agent: NativeAgent }) => {
      if (p.agent === agent && open.run) open.run.failed ??= CLOSED;
    });
    // Ahead of DSH Desktop's windows. Only what comes up in a turn aided
    // asked for goes to it: one the owner began in a window asks there.
    const ours = (a: unknown) => a === agent && open.run?.asked === true && open.run.turn !== undefined && !this.closing;
    on(
      "approval/request",
      async (r: { agent: unknown; callId?: string }, next: () => Promise<unknown>) => {
        if (!ours(r.agent) || r.callId === undefined) return next();
        await this.tail; // the call it is about goes first
        let answer: { outcome: { outcome: string; optionId?: string } };
        try {
          answer = (await this.ask("session/request_permission", {
            toolCall: { toolCallId: r.callId },
            options: [
              { optionId: "allow-once", name: "Allow once", kind: "allow_once" },
              { optionId: "reject-once", name: "Reject", kind: "reject_once" },
            ],
          })) as typeof answer;
        } catch {
          return this.closing ? next() : "rejected";
        }
        if (answer.outcome.outcome === "cancelled") return "cancelled";
        return answer.outcome.optionId === "allow-once" ? "allowed-once" : "rejected";
      },
      { prepend: true },
    );
    on(
      "user-questions/request",
      async (r: { agent?: unknown; questions: Question[] }, next: () => Promise<unknown>) => {
        if (!ours(r.agent)) return next();
        await this.tail;
        let answer: { action: string; content?: Record<string, unknown> };
        try {
          answer = (await this.ask("elicitation/create", formOf(r.questions))) as typeof answer;
        } catch (e) {
          if (this.closing) return next();
          throw e;
        }
        if (answer.action !== "accept") throw new Error("the owner chose not to answer");
        return { answers: r.questions.map((q) => answerOf(q, answer.content?.[q.id])) };
      },
      { prepend: true },
    );
  }

  private event(open: Open, e: SessionEvent) {
    const { agent } = open;
    // At work with no message taken: DSH went on by itself (a subagent came back).
    if (!open.run && (e.type === "assistant/message" || e.type === "tool/call")) this.begin(open, e.data.turn, "");
    const { run } = open;
    switch (e.type) {
      case "turn/start":
        if (run?.turn !== undefined) {
          run.turn = e.data.turn;
          run.end = undefined;
        }
        return;
      case "turn/end":
        if (run && run.turn === e.data.turn) {
          run.end = e.data.reason;
          run.failed = undefined; // the log's word for it stands
          if (run.cancelled) {
            open.run = undefined; // what is queued behind it begins at once, and is not it
            run.stopped.resolve();
          }
        }
        return;
      case "assistant/message": {
        const { id, content } = e.data.message!;
        for (const b of content) {
          if (!b.text || (b.type !== "reasoning" && b.type !== "text")) continue;
          this.update({ sessionUpdate: b.type === "reasoning" ? "agent_thought_chunk" : "agent_message_chunk", messageId: id, content: { type: "text", text: b.text } });
        }
        const size = agent.session.requestContext?.()?.contextWindow;
        const meter = this.get<{ measure(s: unknown): { totalTokens: number } }>("tokenMeter");
        if (e.data.usage !== undefined && size !== undefined && meter) this.update({ sessionUpdate: "usage_update", used: meter.measure(agent.session).totalTokens, size });
        return;
      }
      case "tool/call":
        this.update({ sessionUpdate: "tool_call", toolCallId: e.data.callId, title: titled(e.data.name ?? "", e.data.arguments ?? ""), kind: "other", status: "in_progress", rawInput: parsed(e.data.arguments ?? "") });
        return;
      case "tool/result": {
        const m = e.data.message!;
        this.update({
          sessionUpdate: "tool_call_update",
          toolCallId: m.toolCallId,
          status: m.isError === true ? "failed" : "completed",
          content: m.content.filter((b) => b.type === "text").map((b) => ({ type: "content", content: { type: "text", text: b.text ?? "" } })),
        });
      }
    }
  }

  // --- To aided ---------------------------------------------------------

  private update(update: object) {
    this.notify("session/update", { update });
  }

  private notify(method: string, params: object) {
    const message = { jsonrpc: JSONRPC, method, params: { sessionId: this.open?.agent.id, ...params } };
    this.tail = this.tail.then(() => this.send(message));
  }

  private ask(method: string, params: object): Promise<unknown> {
    const id = ++this.nextId;
    return new Promise((resolve, reject) => {
      this.asked.set(id, { resolve, reject });
      this.send({ jsonrpc: JSONRPC, id, method, params: { sessionId: this.open?.agent.id, ...params } });
    });
  }

  /**
   * aided is done with the session, or gone: the turn it asked for stops and
   * its tools go. The session stays the Host's, open as any other there; a
   * turn the owner began in DSH Desktop runs on.
   */
  close(): Promise<void> {
    this.closing ??= this.letGo();
    return this.closing;
  }

  private async letGo() {
    const { open } = this;
    if (!open) return;
    const { run } = open;
    if (run?.asked) {
      await this.cancel(open).catch(() => {});
      await run.stopped.promise;
    }
    for (const w of this.asked.values()) w.reject(new Error("Aide let go of the session"));
    this.asked.clear();
    for (const off of this.listening) off();
    await Promise.allSettled(open.mcp.map(async (m) => m.dispose()));
    this.all.release(open.agent.id, this);
    this.open = undefined;
  }
}

function newRun(asked: boolean): Run {
  return { asked, ids: new Set(), turn: undefined, end: undefined, failed: undefined, cancelled: false, abort: new AbortController(), stopped: Promise.withResolvers<void>() };
}

function cwdOf(p: Record<string, unknown>): string {
  if (typeof p.cwd !== "string" || !isAbsolute(p.cwd)) throw new RpcError(CODE_PARAMS, "cwd must be an absolute path");
  return p.cwd;
}

async function sameFolder(a: string | undefined, b: string): Promise<boolean> {
  if (a === undefined) return false;
  const real = (p: string) => realpath(p).catch(() => p);
  return (await real(a)) === (await real(b));
}

/** A model as ACP's option names it, as DSH's own ACP bridge does: ["provider","model"]. */
function modelValue(m: { provider: string; model: string }): string {
  return JSON.stringify([m.provider, m.model]);
}

function selectionOf(value: string): Selection {
  const v = parsed(value);
  if (!Array.isArray(v) || v.length !== 2 || typeof v[0] !== "string" || typeof v[1] !== "string") throw new RpcError(CODE_PARAMS, `no model ${value}`);
  return { provider: v[0], model: v[1] };
}

/** A tool call in a line: its name, and what it acts on. */
function titled(name: string, args: string): string {
  const input = parsed(args) as Record<string, unknown> | undefined;
  const on = ["command", "file_path", "path", "pattern", "query", "url"].map((k) => input?.[k]).find((v) => typeof v === "string" && v.trim() !== "") as string | undefined;
  return on === undefined ? name : `${name}: ${on.trim().split("\n")[0]}`;
}

function parsed(s: string): unknown {
  try {
    return JSON.parse(s);
  } catch {
    return s;
  }
}

function textOf(content: readonly Block[]): string {
  const text = content.map((b) => (b.type === "text" ? (b.text ?? "") : "")).join("");
  return text.replace(/\s+/g, " ").trim().slice(0, 200);
}

/** An ACP prompt as DSH's session controller takes one; a linked file is named in the text, as DSH's ACP bridge does. */
function contentOf(prompt: unknown): PromptPart[] {
  if (!Array.isArray(prompt) || prompt.length === 0) throw new RpcError(CODE_PARAMS, "the prompt is empty");
  return prompt.map((b: Record<string, unknown>): PromptPart => {
    switch (b.type) {
      case "text":
        return { type: "text", text: String(b.text) };
      case "image":
        return { type: "image", mediaType: String(b.mimeType), data: String(b.data) };
      case "resource_link":
        return { type: "text", text: `\n[resource_link name=${JSON.stringify(b.name)} uri=${JSON.stringify(b.uri)}]\n` };
      default:
        throw new RpcError(CODE_PARAMS, `DSH takes no ${String(b.type)} in a prompt`);
    }
  });
}

/** DSH's name for an MCP server's tools: letters, digits, _ and -, at most 32. */
function serverName(name: string): string {
  if (/^[A-Za-z0-9_-]{1,32}$/.test(name)) return name;
  return `${name.replace(/[^A-Za-z0-9_-]+/g, "_").slice(0, 20)}_${createHash("sha256").update(name).digest("hex").slice(0, 8)}`;
}

/** DSH's questions as one form, a field each. */
function formOf(questions: Question[]): object {
  const field = (q: Question) => {
    const choices = (q.options ?? []).map((o) => ({ const: o.label, title: o.label }));
    const about = (q.options ?? []).filter((o) => o.description).map((o) => `- ${o.label}: ${o.description}`);
    return {
      title: q.header || q.question,
      description: [q.question, q.detail, ...about].filter(Boolean).join("\n"),
      ...(choices.length === 0 ? { type: "string" } : q.multiSelect ? { type: "array", items: { anyOf: choices } } : { type: "string", oneOf: choices }),
    };
  };
  return {
    mode: "form",
    message: "",
    requestedSchema: { type: "object", properties: Object.fromEntries(questions.map((q) => [q.id, field(q)])), required: questions.map((q) => q.id) },
  };
}

function answerOf(q: Question, v: unknown): { id: string; selected: string[]; custom?: string } {
  const given = (Array.isArray(v) ? v : v === undefined || v === "" ? [] : [v]).map(String);
  const offered = new Set(q.options?.map((o) => o.label));
  const custom = given.filter((g) => !offered.has(g)).join(", ");
  return { id: q.id, selected: given.filter((g) => offered.has(g)), ...(custom ? { custom } : {}) };
}
