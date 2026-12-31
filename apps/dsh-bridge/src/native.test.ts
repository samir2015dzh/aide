import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type TestContext, test } from "node:test";
import { FakeDsh } from "../testing/dsh.ts";
import { type BridgeError, DshHost } from "./host.ts";
import { NativeSessions } from "./native.ts";
import { BridgeServer } from "./server.ts";

type Msg = { id?: number; method?: string; params?: Record<string, any>; result?: any; error?: { code: number; message: string } };

const MCP = [{ name: "aide", command: "/bin/aided", args: ["message-mcp"], env: [{ name: "T", value: "1" }] }];

/** A DSH, and aided's connections to it through the real endpoint. */
async function host(t: TestContext) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "hmnative-")));
  const dsh = new FakeDsh();
  const native = new NativeSessions(dsh.ctx, new DshHost(dsh.ctx, root), "0-test", async () => ({ Config: (c: object) => c }));
  const server = new BridgeServer(new DshHost(dsh.ctx, root), { home: join(root, "b"), version: "0-test", native });
  const r = await server.start();
  t.after(async () => {
    await server.close();
    rmSync(root, { recursive: true, force: true });
  });
  const folder = (name: string) => {
    mkdirSync(join(root, name), { recursive: true });
    return join(root, name);
  };
  const aided = async (answer: (m: Msg) => unknown = () => ({})) => {
    const s = connect(r.endpoint);
    s.setEncoding("utf8");
    const got: Msg[] = [];
    const waiting = new Map<number, (m: Msg) => void>();
    let buf = "";
    let wake = () => {};
    let up = (_: unknown) => {};
    const switched = new Promise((res) => (up = res));
    s.on("data", (c: string) => {
      buf += c;
      for (let nl; (nl = buf.indexOf("\n")) >= 0; buf = buf.slice(nl + 1)) {
        const m = JSON.parse(buf.slice(0, nl)) as Msg;
        if (m.id === 0) up(m);
        else if (m.method && m.id !== undefined) {
          got.push(m);
          const a = answer(m);
          if (a !== undefined) s.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: a }) + "\n");
        } else if (m.method) got.push(m);
        else waiting.get(m.id!)?.(m);
        wake();
      }
    });
    s.write(JSON.stringify({ id: 0, token: r.token, method: "acp" }) + "\n");
    await switched;
    let n = 0;
    const call = (method: string, params: object = {}) =>
      new Promise<Msg>((res) => {
        waiting.set(++n, res);
        s.write(JSON.stringify({ jsonrpc: "2.0", id: n, method, params }) + "\n");
      });
    const until = async (what: (m: Msg) => boolean) => {
      for (;;) {
        const m = got.find(what);
        if (m) return m;
        await new Promise<void>((res) => (wake = res));
      }
    };
    const said = () => got.filter((m) => m.params?.update?.sessionUpdate === "agent_message_chunk").map((m) => m.params!.update.content.text as string);
    const start = async (cwd: string, aide: object = {}, mcpServers: object[] = []) => (await call("session/new", { cwd, mcpServers, _meta: { aide } })).result.sessionId as string;
    const prompt = (sessionId: string, text: string) => call("session/prompt", { sessionId, prompt: [{ type: "text", text }] });
    return { call, got, until, said, start, prompt, close: () => s.destroy(), notify: (method: string, params: object) => s.write(JSON.stringify({ jsonrpc: "2.0", method, params }) + "\n") };
  };
  return { dsh, aided, folder };
}

test("a session is the Host's own: in its folder's workspace, titled, with Aide's tools; two folders don't mix", async (t) => {
  const { dsh, aided, folder } = await host(t);
  const [a, b] = [await aided(), await aided()];
  assert.equal((await a.call("initialize", { protocolVersion: 1 })).result.protocolVersion, 1);
  const s1 = await a.start(folder("one"), { title: "Fix it", workspaceTitle: "one · Aide" }, MCP);
  const s2 = await b.start(folder("two"), { title: "Other" });
  assert.deepEqual(dsh.workspaces.map((w) => [w.path, w.title, w.sessionIds]), [[folder("one"), "one · Aide", [s1]], [folder("two"), "two", [s2]]]);
  const agent = dsh.agents.get(s1)!;
  assert.equal(agent.session.title, "Fix it");
  assert.deepEqual(agent.plugins[0]!.config, { transport: "stdio", serverName: "aide", command: "/bin/aided", args: ["message-mcp"], env: { T: "1" }, cwd: folder("one"), failOnStartupError: true });

  const [r1, r2] = await Promise.all([a.prompt(s1, "cwd"), b.prompt(s2, "cwd")]);
  assert.deepEqual([r1.result, r2.result], [{ stopReason: "end_turn" }, { stopReason: "end_turn" }]);
  assert.deepEqual([a.said(), b.said()], [[`cwd: ${folder("one")}`], [`cwd: ${folder("two")}`]]);
  assert.deepEqual(a.got.map((m) => m.params!.update.sessionUpdate), ["agent_thought_chunk", "agent_message_chunk", "usage_update"]);
  assert.deepEqual([a.got[2]!.params!.update.used, a.got[2]!.params!.update.size], [42, 1000]);
  await a.call("_aide/set_title", { sessionId: s1, title: "Renamed" });
  assert.equal(agent.session.title, "Renamed");

  // Let go of: the session stays the Host's, its Aide tools gone; taken again, it goes on.
  await a.call("session/close", { sessionId: s1 });
  assert.equal(agent.plugins[0]!.disposed, true);
  const c = await aided();
  assert.equal((await c.call("session/resume", { sessionId: s1, cwd: folder("one"), mcpServers: MCP })).error, undefined);
  await c.prompt(s1, "again");
  assert.deepEqual(c.said(), ["you said: again"]);
  assert.equal((await b.call("session/resume", { sessionId: s1, cwd: folder("one") })).error?.code, -32602); // has one
  const d = await aided();
  assert.equal((await d.call("session/resume", { sessionId: s1, cwd: folder("two") })).error?.code, -32602);
  assert.equal((await d.call("session/resume", { sessionId: "gone", cwd: folder("one") })).error?.code, -32002);
});

test("model, effort and permissions: set on the session, read back from DSH; one not kept or not offered fails", async (t) => {
  const { dsh, aided, folder } = await host(t);
  const a = await aided();
  const id = await a.start(folder("p"));
  const set = (configId: string, value: string) => a.call("session/set_config_option", { sessionId: id, configId, value });
  const model = '["magpie","group/deepseek-v4.1"]';
  await set("model", model);
  await set("reasoning_effort", "high");
  const now = (await set("mode", "danger-full-access")).result.configOptions as { id: string; currentValue: string }[];
  assert.deepEqual(now.map((o) => [o.id, o.currentValue]), [["model", model], ["reasoning_effort", "high"], ["mode", "danger-full-access"]]);
  await a.prompt(id, "settings");
  assert.deepEqual(a.said(), ['settings: {"provider":"magpie","model":"group/deepseek-v4.1","reasoningEffort":"high","permission":"danger-full-access"}']);
  for (const [k, v] of [["model", '["magpie","gpt"]'], ["model", "x"], ["reasoning_effort", "huge"], ["mode", "custom"], ["speed", "fast"]] as const) {
    assert.ok((await set(k, v)).error, `${k} ${v}`);
  }
  dsh.keepsModel = true;
  assert.match((await set("model", '["magpie","group/deepseek-v4.1-flash"]')).error!.message, /DSH kept/);
});

test("stop, steer, failure: a turn's end is the Host's; what the owner queued in DSH Desktop stays", async (t) => {
  const { dsh, aided, folder } = await host(t);
  const a = await aided();
  const id = await a.start(folder("p"));
  const steer = (text: string) => a.call("_aide/steer", { sessionId: id, prompt: [{ type: "text", text }] });
  assert.ok((await steer("too early")).error);
  let turn = a.prompt(id, "wait");
  await a.until((m) => m.params?.update?.content?.text === "waiting");
  assert.equal((await steer("left")).error, undefined);
  assert.deepEqual((await turn).result, { stopReason: "end_turn" });
  assert.deepEqual(a.said(), ["waiting", "steered: left"]);

  a.got.length = 0;
  turn = a.prompt(id, "wait");
  await a.until((m) => m.params?.update?.content?.text === "waiting");
  dsh.type(id, "mine"); // queued behind it in a window
  a.notify("session/cancel", { sessionId: id });
  assert.deepEqual((await turn).result, { stopReason: "cancelled" });
  await a.until((m) => m.params?.state === "ended");
  assert.equal(a.said().at(-1), "you said: mine");

  assert.match((await a.prompt(id, "fail")).error!.message, /^turn failed: no API key/);
  assert.equal((await a.prompt(id, "still there")).result.stopReason, "end_turn");
});

test("a turn cut short is not told as done: stopped in a window, DSH closing under it, a message DSH blocked (工单 #323)", async (t) => {
  const { dsh, aided, folder } = await host(t);
  const a = await aided();
  const id = await a.start(folder("p"));
  const cut = async (kind: string) => {
    a.got.length = 0;
    const turn = a.prompt(id, "wait");
    await a.until((m) => m.params?.update?.content?.text === "waiting");
    dsh.agents.get(id)!.cancel({ kind });
    return turn;
  };
  assert.deepEqual((await cut("user")).result, { stopReason: "cancelled" });
  assert.equal((await cut("disposed")).error!.message, "DSH stopped before the turn ended");
  assert.match((await a.prompt(id, "block")).error!.message, /^turn failed: DSH blocked the message/);
  assert.deepEqual((await a.prompt(id, "go on")).result, { stopReason: "end_turn" });
});

test("a turn the owner begins in DSH Desktop is told as it starts and ends, and not stopped with the connection", async (t) => {
  const { dsh, aided, folder } = await host(t);
  const a = await aided();
  const id = await a.start(folder("p"));
  dsh.type(id, "hello there");
  const end = await a.until((m) => m.params?.state === "ended");
  assert.deepEqual(a.got.filter((m) => m.method === "_aide/turn").map((m) => m.params), [{ sessionId: id, state: "started", by: "hello there" }, { sessionId: id, state: "ended", stopReason: "end_turn" }]);
  assert.equal(a.got.at(-1), end, "all it said goes before its end");
  dsh.type(id, "wait");
  await a.until((m) => m.params?.by === "wait");
  a.close();
  await new Promise((r) => setTimeout(r, 50));
  assert.equal(dsh.agents.get(id)!.status, "running");
  dsh.agents.get(id)!.cancel({});
});

test("approvals and questions go to aided in its own turns, to DSH Desktop's windows in others", async (t) => {
  const { dsh, aided, folder } = await host(t);
  const a = await aided((m) => (m.method === "elicitation/create" ? { action: "accept", content: { q1: "blue" } } : { outcome: { outcome: "selected", optionId: "allow-once" } }));
  const window: string[] = [];
  dsh.on("approval/request", async () => (window.push("approval"), "rejected"));
  const id = await a.start(folder("p"));
  await a.prompt(id, "run");
  await a.prompt(id, "ask");
  assert.deepEqual(a.said(), ["tool: allowed-once", 'answer: [{"id":"q1","selected":["blue"]}]']);
  const kinds = a.got.map((m) => m.params!.update?.sessionUpdate ?? m.method);
  assert.deepEqual(kinds.slice(0, 3), ["tool_call", "session/request_permission", "tool_call_update"]);
  const form = a.got.find((m) => m.method === "elicitation/create")!.params!.requestedSchema;
  assert.deepEqual(form.properties.q1, { title: "Color", description: "Which?\n- red: warm", type: "string", oneOf: [{ const: "red", title: "red" }, { const: "blue", title: "blue" }] });
  assert.deepEqual(window, []);
  dsh.type(id, "run");
  await a.until((m) => m.params?.state === "ended");
  assert.deepEqual(window, ["approval"]);
});

test("aided gone mid-turn: its turn stops, a question it had goes to DSH Desktop; another connection takes the session over", async (t) => {
  const { dsh, aided, folder } = await host(t);
  const a = await aided(() => undefined); // never answers
  const id = await a.start(folder("p"), {}, MCP);
  void a.prompt(id, "ask");
  await a.until((m) => m.method === "elicitation/create");
  a.close();
  const b = await aided();
  assert.equal((await b.call("session/resume", { sessionId: id, cwd: folder("p"), mcpServers: MCP })).error, undefined);
  const agent = dsh.agents.get(id)!;
  assert.equal(agent.status, "idle");
  assert.deepEqual(agent.plugins.map((p) => p.disposed), [true, false]);
  assert.equal((await b.prompt(id, "on")).result.stopReason, "end_turn");
});

test("Aide's tools not started, or a Host without DSH Desktop's services: said, not skipped", async (t) => {
  const { dsh, aided, folder } = await host(t);
  dsh.mcpFails = "spawn ENOENT";
  const a = await aided();
  assert.match((await a.call("session/new", { cwd: folder("p"), mcpServers: MCP })).error!.message, /spawn ENOENT/);
  assert.equal(new NativeSessions({ get: () => undefined }, new DshHost({ get: () => undefined }, ""), "0").available(), false);
});

test("discard deletes a session that never got a message, once DSH has it no longer open, and no other", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "hmdiscard-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const folder = join(root, "work");
  mkdirSync(folder);
  const params = (aide: object) => ({ cwd: folder, mcpServers: [], _meta: { aide } });
  // aided's own requests, answered in order.
  const connect = (dsh: FakeDsh) => {
    const waiting = new Map<number, (m: Msg) => void>();
    const c = new NativeSessions(dsh.ctx, new DshHost(dsh.ctx, root), "0-test").connect((m) => waiting.get((m as Msg).id!)?.(m as Msg));
    let n = 0;
    return (method: string, p: object) => new Promise<Msg>((res) => (waiting.set(++n, res), c.receive(JSON.stringify({ jsonrpc: "2.0", id: n, method, params: p }))));
  };
  const refused = (code: string) => (e: BridgeError) => e.code === code;

  const before = new FakeDsh(root);
  const make = async (sessionId: string) => {
    const call = connect(before);
    const r = await call("session/new", params({ title: sessionId, sessionId }));
    assert.equal(r.result.sessionId, sessionId); // under the id aided chose
    await call("session/set_config_option", { sessionId, configId: "mode", value: "danger-full-access" });
    return call;
  };
  await make("shell");
  await (await make("worked"))("session/prompt", { sessionId: "worked", prompt: [{ type: "text", text: "hello" }] });
  await make("queued");
  before.agents.get("queued")!.append("agent/inbox/spliced", { target: "next-turn", start: 0, inserted: [{ source: { kind: "user" } }] });
  await make("strange");
  before.agents.get("strange")!.append("something/new", {});
  await make("with-files");
  const [project] = readdirSync(join(root, "sessions"));
  const dir = (id: string) => join(root, "sessions", project!, id);
  writeFileSync(join(dir("with-files"), "notes.txt"), "the owner's");

  // Open in DSH: kept, whatever is in it.
  await assert.rejects(new DshHost(before.ctx, root).discard("shell"), refused("busy"));
  assert.ok(existsSync(dir("shell")));
  await assert.rejects(new DshHost(before.ctx, root).discard("worked"), refused("used"));

  // DSH restarted.
  const dsh = new FakeDsh(root);
  const h = new DshHost(dsh.ctx, root);
  // Another DSH process has it open.
  const lock = await dsh.stored!.persistence.open("shell", "write");
  await assert.rejects(h.discard("shell"), refused("busy"));
  await lock.close();
  const cache = join(root, "storages", "session_projcache", "sessions");
  mkdirSync(cache, { recursive: true });
  writeFileSync(join(cache, "shell.json"), "{}");
  await h.discard("shell");
  assert.ok(!existsSync(dir("shell")) && !existsSync(join(cache, "shell.json")));
  assert.deepEqual(dsh.workspaces[0]!.sessionIds, ["worked", "queued", "strange", "with-files"]);
  await assert.rejects(h.discard("shell"), refused("not-found"));

  for (const id of ["worked", "queued", "strange", "with-files"]) {
    await assert.rejects(h.discard(id), refused("used"), id);
    assert.ok(existsSync(join(dir(id), "session.v4.jsonl")), id);
    await (await dsh.stored!.persistence.open(id, "write")).close(); // its lock let go
  }
  await assert.rejects(h.discard(".."), refused("bad-request"));
  await assert.rejects(new DshHost({ get: () => undefined }, root).discard("worked"), refused("unavailable"));
});
