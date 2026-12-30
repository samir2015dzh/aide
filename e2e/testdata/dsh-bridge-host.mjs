// A stand-in DSH Host for TestDSHBridgePlugin and the desktop's dsh spec:
// loads the real bridge plugin (apps/dsh-bridge, its TypeScript source)
// with a context that has DSH's services, and prints what DSH would have
// been asked, one JSON per line. With FAKE_DSH_LOG (an uncompressed
// session.v4.jsonl), a prompt is also written there as DSH writes a user
// message, its request id as the source's rpcId, and what a prompt set
// first (the session's model, its permission preset) is appended to
// FAKE_DSH_LOG + ".actions", one JSON per line. While the file FAKE_DSH_LOG +
// ".busy" is there, a turn runs in that session: prompts wait in its inbox, as
// DSH keeps them, and are written once the file is gone (the turn ended); a
// turn stopped removes the file and leaves them waiting, until resumeQueue. The tools the plugin
// registers are kept as DSH's registry keeps them; a line {"call": {tool,
// sessionId, args}} on stdin runs one as that session's model would call it,
// and prints {"toolResult"} or {"toolError": {code, message}}. Ends
// (disposing the plugin) when stdin closes.
//
// DSH Desktop's workspaces (工单 #279) are kept in memory as
// @deepseek-ai/dsh-workspace keeps them: a workspace's path is its
// realpath, a missing folder is refused, a session goes only in the
// workspace of the folder its header names. Sessions are read from
// DSH_HOME/sessions/*/<id>/session.v4.jsonl (uncompressed), as DSH's session
// store lists what another DSH process wrote. A session placed prints
// {"workspaceAttached": {sessionId, path, title}}.
import { appendFileSync, existsSync, readdirSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
const [entry] = process.argv.slice(2);
// Before the plugin loads (TypeScript, stripped by Node): a test that waits
// for "ready" can tell a Node that never ran from a plugin that never loaded.
process.stdout.write(JSON.stringify({ node: process.version }) + "\n");
const mod = await import(pathToFileURL(entry).href); // a Windows path (D:\...) is no module URL
const log = process.env.FAKE_DSH_LOG;
const append = (type, data, more) => {
  if (!log) return;
  const seqs = readFileSync(log, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l).seq).filter((s) => typeof s === "number");
  const seq = seqs.length ? Math.max(...seqs) + 1 : 0;
  appendFileSync(log, JSON.stringify({ type, seq, time: Date.now(), ...more, data }) + "\n");
};
const message = (req) => ({ id: req.requestId, role: "user", content: req.content, source: { kind: "user", rpcId: req.requestId } });
const record = (m) => append("user/message", m, { surfaceOp: "append" });
// The session FAKE_DSH_LOG is of, and the turn a test has run in it.
const owned = log && basename(dirname(log));
const busyFile = `${log}.busy`;
const busy = () => !!log && existsSync(busyFile);
const inbox = { nextTurn: [], nextStep: [] };
let turn = 100;
let running = false;
let held = false; // stopped: what waits stays
const drain = () => {
  for (const m of [...inbox.nextStep.splice(0), ...inbox.nextTurn.splice(0)]) record(m);
};
const step = () => {
  if (busy() !== running) {
    running = !running;
    append(running ? "turn/start" : "turn/end", running ? { turn: ++turn } : { turn, reason: held ? { kind: "aborted", reason: { kind: "user" } } : { kind: "completed" } });
  }
  if (!running && !held) drain();
};
if (log) setInterval(step, 100).unref();
const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const act = (o) => {
  out(o);
  if (log) appendFileSync(log + ".actions", JSON.stringify(o) + "\n");
};
const live = new Set(["s_live"]);
// Every session's model and permission preset, as DSH's projections would tell them.
const model = new Map();
const permission = new Map();
const agentOf = (id) => ({
  id,
  status: live.has(id) || (id === owned && busy()) ? "running" : "idle",
  session: { id },
  ...(id === owned && { inbox }),
  cancel: (r, options) => {
    out({ cancel: id, reason: r });
    if (id !== owned || !busy()) return;
    held = true;
    if (!options?.keepInbox) inbox.nextTurn.length = inbox.nextStep.length = 0;
    rmSync(busyFile);
    step();
  },
});
const tools = new Map();
const sessionsDir = join(process.env.DSH_HOME ?? "", "sessions");
const written = () =>
  (existsSync(sessionsDir) ? readdirSync(sessionsDir) : []).flatMap((p) =>
    readdirSync(join(sessionsDir, p))
      .filter((id) => existsSync(join(sessionsDir, p, id, "session.v4.jsonl")))
      .map((id) => ({ id, header: JSON.parse(readFileSync(join(sessionsDir, p, id, "session.v4.jsonl"), "utf8").split("\n")[0]) })),
  );
const headerOf = (id) => written().find((s) => s.id === id)?.header;
const workspaces = [];
const workspace = (path, title) => {
  const w = {
    id: `ws-${workspaces.length + 1}`,
    path,
    title: title ?? basename(path),
    sessionIds: [],
    attachSession: async (id) => {
      const h = headerOf(id);
      if (!h?.cwd || !existsSync(h.cwd) || realpathSync(h.cwd) !== path) throw new Error(`session ${id} does not work in ${path}`);
      if (!w.sessionIds.includes(id)) w.sessionIds.push(id);
      out({ workspaceAttached: { sessionId: id, path, title: w.title } });
    },
  };
  workspaces.push(w);
  return w;
};
const services = {
  workspaceRegistry: {
    resolveByPath: async (path) => {
      const real = realpathSync(path); // ENOENT for a folder that is gone, as DSH's
      return workspaces.find((w) => w.path === real);
    },
    create: async (path, title) => workspace(realpathSync(path), title),
    // The archive set, as @deepseek-ai/dsh-workspace keeps it: a session it
    // does not know, or one at work here, is refused with DSH's own error names.
    archivedSessionIds: [],
    archiveSession: async (id, options) => {
      const reg = services.workspaceRegistry;
      if (reg.archivedSessionIds.includes(id)) return;
      if (!headerOf(id) && !live.has(id)) throw Object.assign(new Error(`cannot archive session '${id}': no such session`), { name: "WorkspaceUnknownSessionError" });
      if (live.has(id) && !options?.stopActivity) throw Object.assign(new Error(`cannot archive session '${id}': the session is active (turn)`), { name: "WorkspaceActiveSessionError" });
      reg.archivedSessionIds = [...reg.archivedSessionIds, id];
      out({ archived: { sessionId: id, stopActivity: options?.stopActivity === true } });
    },
    unarchiveSession: async (id) => {
      const reg = services.workspaceRegistry;
      if (!reg.archivedSessionIds.includes(id)) return;
      reg.archivedSessionIds = reg.archivedSessionIds.filter((x) => x !== id);
      out({ unarchived: { sessionId: id } });
    },
  },
  sessionPersistence: {
    stat: async (id) => {
      const header = headerOf(id);
      return header ? { header } : undefined;
    },
  },
  tools: {
    register: (def) => {
      tools.set(def.name, def);
      out({ registered: def.name });
      return () => tools.delete(def.name);
    },
  },
  sessionController: {
    prompt: async (req, signal) => {
      if (req.content[0]?.text === "hang") return new Promise(() => {}); // DSH that never takes it
      held = false; // a message wakes a stopped session, which goes on with what waits
      if (req.sessionId === owned && busy()) inbox[req.mode === "steer" ? "nextStep" : "nextTurn"].push(message(req));
      else record(message(req));
      out({ prompt: req, signal: signal instanceof AbortSignal });
    },
    updateQueue: async ({ sessionId, itemId, action }) => {
      const at = Object.values(inbox).find((q) => q.some((m) => m.id === itemId));
      if (sessionId !== owned || !at) throw Object.assign(new Error("no such item"), { code: "session/queue-item-not-found" });
      const i = at.findIndex((m) => m.id === itemId);
      if (action.kind === "edit") at[i] = { ...at[i], content: action.content };
      else {
        const [m] = at.splice(i, 1);
        if (action.kind === "steer") inbox.nextStep.push(m);
      }
      act({ updateQueue: action.kind });
    },
    resumeQueue: async () => {
      held = false;
      step();
    },
    resolveAgent: async (id) => ({ agent: agentOf(id) }),
    list: async () => ({ items: written().map((s) => ({ sessionId: s.id, updatedAt: s.header.createdAt ?? 0, running: false })) }),
    selectModel: async (req) => {
      model.set(req.sessionId, { provider: req.provider, model: req.model, reasoningEffort: req.reasoningEffort });
      act({ selectModel: req });
    },
  },
  agents: { get: (id) => (live.has(id) || (id === owned && (busy() || inbox.nextTurn.length + inbox.nextStep.length > 0)) ? agentOf(id) : undefined) },
  sessions: { flush: async () => out({ flush: true }) },
  llm: {
    listProviders: () => [{ id: "deepseek", name: "DeepSeek" }],
    listModels: async () => [{ id: "deepseek-v4", name: "DeepSeek V4" }, { id: "deepseek-v4-flash", name: "V4 Flash" }],
    resolveModelInfo: async (_p, m) => (m === "deepseek-v4" ? { reasoning: { efforts: [{ id: "low" }, { id: "high" }] } } : {}),
    resolveCallConfig: async (sel) => {
      if (!sel.model.startsWith("deepseek-v4")) throw new Error("no such model");
      return {};
    },
  },
  permissionPresets: {
    catalog: () => ({ options: [{ value: "ask", name: "Ask first" }, { value: "auto", name: "Auto review", description: "reviewed" }] }),
    names: ["ask", "auto"],
    current: (session) => permission.get(session.id) ?? "ask",
  },
  commands: {
    find: (_agent, name) => (name === "permission" ? {} : undefined),
    execute: async (agent, line) => {
      permission.set(agent.id, line.split(" ")[1]);
      act({ command: line, sessionId: agent.id });
      return { result: { kind: "success" } };
    },
  },
  // As DSH 0.3.0 has it: getProjections, and snapshot its deprecated alias.
  sessionProjections: {
    getProjections: (session) => ({ values: { modelSelection: { next: model.get(session.id) ?? { provider: "deepseek", model: "deepseek-v4-flash" } } } }),
    snapshot: () => {
      throw new Error("snapshot is deprecated in DSH 0.3.0");
    },
  },
};
const disposers = [];
mod.apply({ get: (name) => services[name], effect: (fn) => disposers.push(fn()) });
out({ ready: true });
let buf = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buf += chunk;
  let nl;
  while ((nl = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, nl).trim();
    buf = buf.slice(nl + 1);
    if (!line) continue;
    const { call } = JSON.parse(line);
    const def = call && tools.get(call.tool);
    if (!def) {
      out({ toolError: { code: "unknown", message: `no tool ${call?.tool}` } });
      continue;
    }
    def.execute(call.args, { agent: agentOf(call.sessionId), signal: new AbortController().signal }).then(
      (v) => out({ toolResult: v }),
      (e) => out({ toolError: { code: e.code ?? "", message: e.message } }),
    );
  }
});
process.stdin.on("end", async () => {
  for (const d of disposers) await d();
  out({ disposed: true });
  process.exit(0);
});
