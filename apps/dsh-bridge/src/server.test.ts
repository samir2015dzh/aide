import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { connect, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { test } from "node:test";
import { type Attached, BridgeError, DshHost, type Host, type Image, type Mode, type Queued, type QueueChange, type Selections, type SessionOptions } from "./host.ts";
import { bridgeHome } from "./index.ts";
import { BridgeServer, type Rendezvous } from "./server.ts";
import { Outbox, replyTool, type Send } from "./outbox.ts";

class FakeHost implements Host {
  prompts: { sessionId: string; requestId: string; text: string; selections?: Selections; images?: Image[]; mode?: Mode }[] = [];
  waiting: Queued[] = [];
  changes: { sessionId: string; itemId: string; change: QueueChange }[] = [];
  cancelled: string[] = [];
  live = new Set<string>(["s_live"]);
  hang = false;
  fail: BridgeError | undefined;
  services() {
    return { sessionController: true, agents: true };
  }
  state(id: string) {
    return { live: this.live.has(id), status: this.live.has(id) ? "running" : "" };
  }
  async prompt(sessionId: string, requestId: string, text: string, signal: AbortSignal, selections?: Selections, images: Image[] = [], mode: Mode = "queue"): Promise<Mode> {
    if (this.fail) throw this.fail;
    if (this.hang) return new Promise<Mode>(() => {}); // ignores the signal, as the worst Host would
    void signal;
    this.prompts.push({ sessionId, requestId, text, ...(selections ? { selections } : {}), ...(images.length ? { images } : {}), ...(mode === "steer" ? { mode } : {}) });
    return mode;
  }
  queue(sessionId: string) {
    return { items: this.live.has(sessionId) ? this.waiting : [], running: this.live.has(sessionId) };
  }
  async changeQueue(sessionId: string, itemId: string, change: QueueChange) {
    if (this.fail) throw this.fail;
    this.changes.push({ sessionId, itemId, change });
    this.waiting = this.waiting.filter((i) => i.id !== itemId || change.kind !== "remove");
  }
  async options(sessionId: string): Promise<SessionOptions> {
    return { models: [{ provider: "deepseek", providerName: "DeepSeek", model: "m1", modelName: "M1", efforts: ["low", "high"] }], permissions: [{ id: "ask", name: "Ask", description: "" }], current: sessionId === "s_live" ? { permission: "ask" } : {} };
  }
  cancel(id: string) {
    if (!this.live.has(id)) return false;
    this.cancelled.push(id);
    return true;
  }
  attached: { sessionId: string; title?: string }[] = [];
  async attach(sessionId: string, title?: string): Promise<Attached> {
    if (this.fail) throw this.fail;
    this.attached.push({ sessionId, ...(title ? { title } : {}) });
    return { workspaceId: "w1", path: "/work", title: title ?? "work", created: true, added: true };
  }
  archives: { sessionId: string; archived: boolean }[] = [];
  async archive(sessionId: string, archived: boolean) {
    if (this.fail) throw this.fail;
    this.archives.push({ sessionId, archived });
    return { archived, changed: true };
  }
  async discard() {
    if (this.fail) throw this.fail;
  }
}

/** A client speaking the bridge's protocol, one request at a time. */
async function client(r: Rendezvous) {
  const s: Socket = connect(r.endpoint);
  await new Promise<void>((res, rej) => s.once("connect", res).once("error", rej));
  s.setEncoding("utf8");
  let buf = "";
  const waiting: ((v: Record<string, unknown>) => void)[] = [];
  s.on("data", (c: string) => {
    buf += c;
    let nl: number;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl);
      buf = buf.slice(nl + 1);
      waiting.shift()?.(JSON.parse(line));
    }
  });
  let n = 0;
  const call = (method: string, params: object = {}, token = r.token) =>
    new Promise<Record<string, unknown>>((res) => {
      waiting.push(res);
      s.write(JSON.stringify({ id: ++n, token, method, params }) + "\n");
    });
  return { call, close: () => s.destroy(), socket: s };
}

async function started(host: Host, promptTimeoutMs = 2000) {
  const home = join(mkdtempSync(join(tmpdir(), "hmbridge-")), "aide-bridge");
  const server = new BridgeServer(host, { home, version: "0.1.0-test", promptTimeoutMs });
  const r = await server.start();
  return { server, r, home };
}

test("the rendezvous is the user's alone and names the endpoint and a token", async () => {
  const { server, r, home } = await started(new FakeHost());
  const onDisk = JSON.parse(readFileSync(join(home, "bridge.json"), "utf8")) as Rendezvous;
  assert.deepEqual(onDisk, r);
  assert.equal(r.protocol, 1);
  assert.match(r.token, /^[0-9a-f]{64}$/);
  if (process.platform !== "win32") {
    assert.equal(statSync(home).mode & 0o777, 0o700);
    assert.equal(statSync(join(home, "bridge.json")).mode & 0o777, 0o600);
    assert.equal(statSync(r.endpoint).mode & 0o777, 0o600);
  }
  await server.close();
  assert.equal(existsSync(join(home, "bridge.json")), false, "removed on close");
});

test("a request without the token is refused and the connection closed", async () => {
  const { server, r } = await started(new FakeHost());
  const c = await client(r);
  const closed = new Promise((res) => c.socket.once("close", res));
  const res = await c.call("hello", {}, "0".repeat(64));
  assert.deepEqual(res.error, { code: "unauthorized", message: "wrong token" });
  await closed;
  await server.close();
});

test("hello, state, prompt in queue order with its request id, cancel", async () => {
  const host = new FakeHost();
  const { server, r } = await started(host);
  const c = await client(r);
  const hello = (await c.call("hello")).result as Record<string, unknown>;
  assert.equal(hello.protocol, 1);
  assert.equal(hello.version, "0.1.0-test");
  assert.deepEqual(hello.services, { sessionController: true, agents: true });
  assert.deepEqual((await c.call("state", { sessionId: "s_live" })).result, { live: true, status: "running" });
  assert.deepEqual((await c.call("state", { sessionId: "s_cold" })).result, { live: false, status: "" });
  assert.deepEqual((await c.call("prompt", { sessionId: "s_live", requestId: "aide-01", text: "继续" })).result, { accepted: true, mode: "queue" });
  assert.deepEqual(host.prompts, [{ sessionId: "s_live", requestId: "aide-01", text: "继续" }]);
  assert.deepEqual((await c.call("cancel", { sessionId: "s_live" })).result, { cancelled: true });
  assert.deepEqual((await c.call("cancel", { sessionId: "s_cold" })).result, { cancelled: false });
  assert.deepEqual(host.cancelled, ["s_live"]);
  c.close();
  await server.close();
});

test("bad input is refused before DSH sees it", async () => {
  const host = new FakeHost();
  const { server, r } = await started(host);
  const c = await client(r);
  for (const params of [
    { sessionId: "s", requestId: "r", text: "   " },
    { sessionId: "", requestId: "r", text: "x" },
    { sessionId: "../x", requestId: "r", text: "x" },
    { sessionId: "s", requestId: "a b", text: "x" },
    { sessionId: "s", requestId: "r", text: "x".repeat(100 * 1024 + 1) },
  ]) {
    const res = await c.call("prompt", params);
    assert.equal((res.error as { code: string }).code, "bad-request", JSON.stringify(params).slice(0, 80));
  }
  assert.equal(((await c.call("nope")).error as { code: string }).code, "bad-request");
  assert.deepEqual(host.prompts, []);
  c.close();
  await server.close();
});

test("a prompt's pictures are read from where aided saved them; what is no picture is refused", async () => {
  const host = new FakeHost();
  const { server, r } = await started(host);
  const c = await client(r);
  assert.ok(((await c.call("hello")).result as { features: string[] }).features.includes("images"));
  const dir = mkdtempSync(join(tmpdir(), "hmbridge-img-"));
  // More than one request line may hold: only its path crosses.
  const png = Buffer.concat([Buffer.from("89504e470d0a1a0a", "hex"), Buffer.alloc(600 * 1024, 7)]);
  const path = join(dir, "截图 1.png");
  writeFileSync(path, png);
  const prompt = (images: unknown) => c.call("prompt", { sessionId: "s_live", requestId: "aide-04", text: "看图", images });
  assert.deepEqual((await prompt([{ path, mediaType: "image/png" }])).result, { accepted: true, mode: "queue" });
  assert.deepEqual(host.prompts, [{ sessionId: "s_live", requestId: "aide-04", text: "看图", images: [{ mediaType: "image/png", data: png.toString("base64") }] }]);
  host.prompts = [];

  const big = join(dir, "big.png");
  writeFileSync(big, Buffer.alloc(3584 * 1024 + 1));
  const codes: string[] = [];
  for (const images of [
    "x",
    [null],
    [{ path: "rel.png", mediaType: "image/png" }],
    [{ path, mediaType: "image/svg+xml" }],
    [{ path: dir, mediaType: "image/png" }],
    [{ path: big, mediaType: "image/png" }],
    Array(21).fill({ path, mediaType: "image/png" }),
    [{ path: join(dir, "gone.png"), mediaType: "image/png" }],
  ])
    codes.push(((await prompt(images)).error as { code: string }).code);
  assert.deepEqual(codes, [...Array(7).fill("bad-request"), "failed"]);
  assert.deepEqual(host.prompts, [], "no message without its picture");
  c.close();
  await server.close();
});

test("a Host that never answers fails the prompt as a timeout, not a silent hang", async () => {
  const host = new FakeHost();
  host.hang = true;
  const { server, r } = await started(host, 200);
  const c = await client(r);
  const t0 = Date.now();
  const res = await c.call("prompt", { sessionId: "s_live", requestId: "aide-02", text: "hi" });
  assert.equal((res.error as { code: string }).code, "timeout");
  assert.ok(Date.now() - t0 < 2000);
  c.close();
  await server.close();
});

test("DSH's refusal comes back with its code", async () => {
  const host = new FakeHost();
  host.fail = new BridgeError("busy", "session/agent-busy: busy");
  const { server, r } = await started(host);
  const c = await client(r);
  assert.deepEqual((await c.call("prompt", { sessionId: "s_live", requestId: "aide-03", text: "hi" })).error, { code: "busy", message: "session/agent-busy: busy" });
  c.close();
  await server.close();
});

test("DshHost: queue mode with the request id, DSH's error codes, cancel only a live Agent", async () => {
  const calls: unknown[] = [];
  let flushed = 0;
  let cancelled = 0;
  const agent = { status: "running", session: {}, cancel: () => void cancelled++ };
  const services: Record<string, unknown> = {
    sessionController: {
      prompt: async (req: unknown) => {
        calls.push(req);
      },
    },
    agents: { get: (id: string) => (id === "s1" ? agent : undefined) },
    sessions: { flush: async () => void flushed++ },
  };
  const host = new DshHost({ get: (n) => services[n] }, "");
  assert.deepEqual(host.services(), { sessionController: true, agents: true });
  await host.prompt("s1", "aide-x", "hello", new AbortController().signal);
  assert.deepEqual(calls, [{ sessionId: "s1", requestId: "aide-x", mode: "queue", content: [{ type: "text", text: "hello" }] }]);
  assert.equal(flushed, 1);
  await host.prompt("s1", "aide-y", "look", new AbortController().signal, undefined, [{ mediaType: "image/png", data: "AAAA" }]);
  assert.deepEqual((calls.pop() as { content: unknown }).content, [{ type: "text", text: "look" }, { type: "image", mediaType: "image/png", data: "AAAA" }]);
  assert.deepEqual(host.state("s1"), { live: true, status: "running" });
  assert.deepEqual(host.state("s2"), { live: false, status: "" });
  assert.equal(host.cancel("s2"), false);
  assert.equal(host.cancel("s1"), true);
  assert.equal(cancelled, 1);

  const err = Object.assign(new Error("busy"), { code: "session/agent-busy" });
  services.sessionController = { prompt: async () => Promise.reject(err) };
  await assert.rejects(host.prompt("s1", "r", "x", new AbortController().signal), (e: BridgeError) => e.code === "busy" && e.message === "session/agent-busy: busy");

  const none = new DshHost({ get: () => undefined }, "");
  assert.deepEqual(none.services(), { sessionController: false, agents: false });
  await assert.rejects(none.prompt("s1", "r", "x", new AbortController().signal), (e: BridgeError) => e.code === "unavailable");
});

test("a prompt steered into the turn, and the queue read and changed, over the wire", async () => {
  const host = new FakeHost();
  host.waiting = [
    { id: "m1", requestId: "aide-1", text: "one", parts: [], steering: true },
    { id: "m2", requestId: "", text: "x".repeat(100 * 1024 + 1), parts: ["image"], steering: false },
  ];
  const { server, r } = await started(host);
  const c = await client(r);
  assert.deepEqual((await c.call("prompt", { sessionId: "s_live", requestId: "aide-1", text: "now", mode: "steer" })).result, { accepted: true, mode: "steer" });
  assert.deepEqual((await c.call("prompt", { sessionId: "s_live", requestId: "aide-2", text: "then" })).result, { accepted: true, mode: "queue" });
  assert.deepEqual(host.prompts.map((p) => p.mode), ["steer", undefined]);
  const q = (await c.call("queue", { sessionId: "s_live" })).result as { items: (Queued & { cut?: boolean })[]; running: boolean };
  assert.equal(q.running, true);
  assert.deepEqual(q.items[0], host.waiting[0]);
  assert.deepEqual([q.items[1].text.length, q.items[1].cut], [100 * 1024, true]);
  await c.call("queueChange", { sessionId: "s_live", itemId: "m1", action: "edit", text: "uno" });
  await c.call("queueChange", { sessionId: "s_live", itemId: "m1", action: "send" });
  const left = (await c.call("queueChange", { sessionId: "s_live", itemId: "m1", action: "remove" })).result as typeof q;
  assert.deepEqual(left.items.map((i) => i.id), ["m2"]);
  assert.deepEqual(host.changes.map((x) => x.change), [{ kind: "edit", text: "uno" }, { kind: "send" }, { kind: "remove" }]);
  for (const bad of [{ action: "edit", text: " " }, { action: "drop" }, { action: "edit" }]) {
    assert.equal(((await c.call("queueChange", { sessionId: "s_live", itemId: "m2", ...bad })).error as { code: string }).code, "bad-request");
  }
  assert.equal(((await c.call("prompt", { sessionId: "s_live", requestId: "aide-3", text: "x", mode: "now" })).error as { code: string }).code, "bad-request");
  assert.equal(host.changes.length, 3);
  c.close();
  await server.close();
});

test("DshHost: steering and the queue through DSH's session controller", async () => {
  type M = { id: string; content: { type: string; text?: string }[]; source: { kind: string; rpcId?: string } };
  const msg = (id: string, text: string, rpcId?: string, more: M["content"] = []): M => ({ id, content: [{ type: "text", text }, ...more], source: { kind: "user", ...(rpcId ? { rpcId } : {}) } });
  const inbox = { nextStep: [] as M[], nextTurn: [] as M[] };
  const cancels: unknown[] = [];
  const again: M[] = [];
  const agent = { id: "s1", status: "running", session: {}, inbox, cancel: (...a: unknown[]) => void cancels.push(a), followup: (m: M) => void again.push(m) };
  const log: unknown[] = [];
  const remote = (code: string) => Object.assign(new Error(code), { code });
  const controller: Record<string, unknown> = {
    prompt: async (r: { mode: string }) => void log.push(r.mode),
    updateQueue: async (r: { itemId: string; action: { kind: string; content?: M["content"] } }) => {
      const at = [inbox.nextStep, inbox.nextTurn].find((l) => l.some((m) => m.id === r.itemId));
      if (!at) throw remote("session/queue-item-not-found");
      const i = at.findIndex((m) => m.id === r.itemId);
      if (r.action.kind === "edit") at[i] = { ...at[i], content: r.action.content! };
      else {
        const [m] = at.splice(i, 1);
        if (r.action.kind === "steer") inbox.nextStep.push(m);
      }
    },
  };
  const services: Record<string, unknown> = { sessionController: controller, agents: { get: (id: string) => (id === "s1" ? agent : undefined) } };
  const host = new DshHost({ get: (n) => services[n] }, "");
  const signal = new AbortController().signal;
  assert.equal(await host.prompt("s1", "aide-1", "x", signal, undefined, [], "steer"), "steer");
  agent.status = "idle";
  assert.equal(await host.prompt("s1", "aide-2", "x", signal, undefined, [], "steer"), "queue", "no turn to steer into");
  assert.equal(await host.prompt("cold", "aide-3", "x", signal, undefined, [], "steer"), "queue");
  assert.deepEqual(log, ["steer", "queue", "queue"]);

  agent.status = "running";
  inbox.nextStep = [{ id: "sub", content: [{ type: "text", text: "a subagent's" }], source: { kind: "agent" } }];
  inbox.nextTurn = [msg("m1", "one", "aide-1"), msg("m2", "look", undefined, [{ type: "image" }]), msg("m3", "three")];
  assert.deepEqual(host.queue("s1"), {
    items: [
      { id: "m1", requestId: "aide-1", text: "one", parts: [], steering: false },
      { id: "m2", requestId: "", text: "look", parts: ["image"], steering: false },
      { id: "m3", requestId: "", text: "three", parts: [], steering: false },
    ],
    running: true,
  });
  assert.deepEqual(host.queue("cold"), { items: [], running: false });
  const ids = () => host.queue("s1").items.map((i) => (i.steering ? ">" : "") + i.id + ":" + i.text);
  await host.changeQueue("s1", "m1", { kind: "edit", text: "uno" });
  await host.changeQueue("s1", "m3", { kind: "send" });
  await host.changeQueue("s1", "m3", { kind: "send" }); // on its way already
  assert.deepEqual(ids(), [">m3:three", "m1:uno", "m2:look"]);
  await assert.rejects(host.changeQueue("s1", "m2", { kind: "edit", text: "words" }), (e: BridgeError) => e.code === "bad-request", "its picture would go");
  await host.changeQueue("s1", "m2", { kind: "remove" });
  for (const gone of [host.changeQueue("s1", "m2", { kind: "remove" }), host.changeQueue("cold", "m1", { kind: "remove" })]) await assert.rejects(gone, (e: BridgeError) => e.code === "not-found");

  // Stopped, what waits stays; sent on: DSH 0.4.0 resumes its queue, an older one gets the message again.
  assert.equal(host.cancel("s1"), true);
  assert.deepEqual(cancels, [[{ kind: "user" }, { keepInbox: true }]]);
  agent.status = "idle";
  await host.changeQueue("s1", "m1", { kind: "send" });
  assert.deepEqual([again.map((m) => m.id), ids()], [["m1"], [">m3:three"]]);
  const resumed: unknown[] = [];
  controller.resumeQueue = async (r: unknown) => void resumed.push(r);
  await host.changeQueue("s1", "m3", { kind: "send" });
  assert.deepEqual([resumed, ids()], [[{ sessionId: "s1" }], [">m3:three"]]);
  await assert.rejects(host.changeQueue("s1", "gone", { kind: "send" }), (e: BridgeError) => e.code === "not-found");
  delete controller.updateQueue;
  await assert.rejects(host.changeQueue("s1", "m3", { kind: "remove" }), (e: BridgeError) => e.code === "unavailable");
});

test("the bridge's folder follows DSH_HOME as aided reads it", () => {
  assert.equal(bridgeHome({ DSH_HOME: "/srv/dsh" }), join("/srv/dsh", "aide-bridge"));
  assert.match(bridgeHome({}), /\.dsh[\\/]aide-bridge$/);
  assert.match(bridgeHome({ DSH_HOME: "  " }), /\.dsh[\\/]aide-bridge$/);
  assert.match(bridgeHome({ DSH_HOME: "~/other" }), /other[\\/]aide-bridge$/);
});

test("options and a prompt's model and permission, over the wire; a bad one refused", async () => {
  const home = mkdtempSync(join(tmpdir(), "hmb-"));
  const host = new FakeHost();
  const server = new BridgeServer(host, { home, version: "t" });
  const r = await server.start();
  const c = await client(r);
  try {
    const hello = (await c.call("hello")).result as { features: string[] };
    assert.deepEqual(hello.features, ["options", "selections", "from", "outbox", "attach", "archive", "discard", "images", "queue"]);
    const opts = (await c.call("options", { sessionId: "s_live" })).result as SessionOptions;
    assert.equal(opts.models[0].model, "m1");
    assert.deepEqual(opts.current, { permission: "ask" });
    await c.call("prompt", { sessionId: "s_live", requestId: "aide-1", text: "go", model: { provider: "deepseek", model: "m1", effort: "high" }, permission: "ask" });
    await c.call("prompt", { sessionId: "s_live", requestId: "aide-2", text: "plain", permission: "" });
    assert.deepEqual(host.prompts, [
      { sessionId: "s_live", requestId: "aide-1", text: "go", selections: { model: { provider: "deepseek", model: "m1", effort: "high" }, permission: "ask" } },
      { sessionId: "s_live", requestId: "aide-2", text: "plain" },
    ]);
    const bad = await c.call("prompt", { sessionId: "s_live", requestId: "aide-3", text: "x", model: { provider: "deepseek", model: "a b" } });
    assert.equal((bad.error as { code: string }).code, "bad-request");
    assert.equal(host.prompts.length, 2);
  } finally {
    c.close();
    await server.close();
  }
});

test("DshHost: options from DSH's services; a prompt sets the model and permission as DSH's pickers do, only when they change", async () => {
  const log: string[] = [];
  const session = { id: "s1" };
  let perm = "ask";
  let model = { provider: "deepseek", model: "m1" } as { provider: string; model: string; reasoningEffort?: string };
  const agent = { id: "s1", status: "idle", session, cancel: () => {} };
  const services: Record<string, unknown> = {
    sessionController: {
      prompt: async (req: { requestId: string }) => void log.push("prompt " + req.requestId),
      resolveAgent: async (id: string) => (id === "s1" ? { agent } : { error: "gone" }),
      selectModel: async (req: { provider: string; model: string; reasoningEffort?: string }) => {
        log.push(`select ${req.provider}/${req.model}/${req.reasoningEffort ?? ""}`);
        model = req;
      },
    },
    agents: { get: (id: string) => (id === "s1" ? agent : undefined) },
    sessions: { flush: async () => {} },
    llm: {
      listProviders: () => [{ id: "deepseek", name: "DeepSeek" }, { id: "broken" }],
      listModels: async (p: string) => (p === "broken" ? Promise.reject(new Error("no key")) : [{ id: "m1", name: "M1" }, { id: "m2" }]),
      resolveModelInfo: async (_p: string, m: string) => (m === "m1" ? { reasoning: { efforts: [{ id: "low" }, { id: "high" }] } } : {}),
      resolveCallConfig: async (sel: { model: string }) => (sel.model === "nope" ? Promise.reject(new Error("unknown")) : {}),
    },
    permissionPresets: {
      catalog: () => ({ options: [{ value: "ask", name: "Ask" }, { value: "auto", name: "Auto", description: "reviewed" }, { value: "custom", name: "Custom" }] }),
      names: ["ask", "auto"],
      current: () => perm,
    },
    commands: {
      find: (_a: unknown, name: string) => name === "permission",
      execute: async (_a: unknown, line: string) => {
        log.push(line);
        perm = line.split(" ")[1];
        return { result: { kind: "success" } };
      },
    },
    // DSH 0.3.0's name; snapshot, its deprecated alias, must not be the one read.
    sessionProjections: { getProjections: () => ({ values: { modelSelection: { next: model } } }), snapshot: () => assert.fail("snapshot is deprecated in DSH 0.3.0") },
  };
  const host = new DshHost({ get: (n) => services[n] }, "");
  const opts = await host.options("s1");
  assert.deepEqual(
    opts.models.map((m) => `${m.provider}/${m.model}:${m.efforts.join(",")}`),
    ["deepseek/m1:low,high", "deepseek/m2:"],
  );
  assert.deepEqual(opts.permissions.map((p) => p.id), ["ask", "auto"]);
  assert.deepEqual(opts.current, { model: { provider: "deepseek", model: "m1", effort: "" }, permission: "ask" });

  const sig = new AbortController().signal;
  await host.prompt("s1", "aide-a", "go", sig, { model: { provider: "deepseek", model: "m1", effort: "high" }, permission: "auto" });
  await host.prompt("s1", "aide-b", "again", sig, { model: { provider: "deepseek", model: "m1", effort: "high" }, permission: "auto" });
  assert.deepEqual(log, ["select deepseek/m1/high", "/permission auto", "prompt aide-a", "prompt aide-b"]);

  await assert.rejects(host.prompt("s1", "aide-c", "x", sig, { model: { provider: "deepseek", model: "nope" } }), (e: BridgeError) => e.code === "bad-request");
  await assert.rejects(host.prompt("s1", "aide-d", "x", sig, { permission: "custom" }), (e: BridgeError) => e.code === "bad-request");
  await assert.rejects(host.prompt("s9", "aide-e", "x", sig, { permission: "ask" }), (e: BridgeError) => e.code === "not-found");
  assert.equal(log.filter((l) => l.startsWith("prompt")).length, 2, "nothing sent when a selection fails");

  // DSH 0.2.2 has snapshot alone.
  services.sessionProjections = { snapshot: () => ({ values: { modelSelection: { next: { provider: "deepseek", model: "m2" } } } }) };
  assert.deepEqual((await host.options("s1")).current.model, { provider: "deepseek", model: "m2", effort: "" });

  // DSH 0.3.0's /permission answers a veto with its reason instead of throwing.
  services.commands = { find: () => true, execute: async () => ({ result: { kind: "error", text: "a policy keeps this session on ask" } }) };
  await assert.rejects(host.prompt("s1", "aide-f", "x", sig, { permission: "ask" }), (e: BridgeError) => e.code === "failed" && e.message.endsWith(": a policy keeps this session on ask"));
});

test("a prompt from an agent tells the model who wrote it and how to answer; a bad sender refused", async () => {
  const host = new FakeHost();
  const { server, r } = await started(host);
  const c = await client(r);
  try {
    await c.call("prompt", { sessionId: "s_live", requestId: "aide-m1", text: "how far?", from: { address: "c_muse", name: "Muse\nthe agent" }, messageId: "msg_01abc" });
    await c.call("prompt", { sessionId: "s_live", requestId: "aide-m2", text: "the owner's" });
    assert.equal(host.prompts[0].text, "[Aide] A message (msg_01abc) from the agent Muse the agent (c_muse), through the owner's Aide. To answer, call aide_message_send.\n\nhow far?");
    assert.equal(host.prompts[1].text, "the owner's");
    const bad = await c.call("prompt", { sessionId: "s_live", requestId: "aide-m3", text: "x", from: { address: "c muse" } });
    assert.equal((bad.error as { code: string }).code, "bad-request");
    assert.equal(host.prompts.length, 2);
  } finally {
    c.close();
    await server.close();
  }
});

test("the outbox: a session's send waits for aided, which takes it once and answers it; unanswered, it fails", async () => {
  const host = new FakeHost();
  const home = join(mkdtempSync(join(tmpdir(), "hmbo-")), "aide-bridge");
  const server = new BridgeServer(host, { home, version: "t" }, new Outbox(300));
  const r = await server.start();
  const c = await client(r);
  const c2 = await client(r);
  try {
    const tool = replyTool(server.outbox);
    assert.equal(tool.name, "aide_message_send");
    assert.deepEqual(tool.parameters.required, ["text"]);
    // A session's model calls the tool; aided, polling, takes the send.
    const taking = c.call("outbox", { waitMs: 2000 });
    const sending = tool.execute({ text: "done: 3 of 4", reply_to: "msg_01abc" }, { agent: { id: "s_live" } });
    const took = (await taking).result as { sends: Send[] };
    assert.equal(took.sends.length, 1);
    const s = took.sends[0];
    assert.deepEqual({ ...s, id: "" }, { id: "", sessionId: "s_live", text: "done: 3 of 4", replyTo: "msg_01abc" });
    // Handed out once.
    assert.deepEqual(((await c.call("outbox", { waitMs: 0 })).result as { sends: Send[] }).sends, []);
    assert.deepEqual((await c2.call("outboxDone", { id: s.id, ok: true, messageId: "msg_02def", to: "c_muse" })).result, { found: true });
    assert.deepEqual(await sending, { message_id: "msg_02def", to: "c_muse" });
    assert.deepEqual(tool.output.render({}, { message_id: "msg_02def", to: "c_muse" }), [{ type: "text", text: "Sent msg_02def to c_muse through Aide." }]);

    // Refused by aided: the tool fails with its reason.
    const refused = tool.execute({ text: "to a session", to: "m_x/s_y" }, { agent: { session: { id: "s_live" } } });
    const refusal = assert.rejects(refused, (e: BridgeError) => e.code === "refused" && /not to sessions/.test(e.message));
    const t2 = ((await c.call("outbox", { waitMs: 2000 })).result as { sends: Send[] }).sends[0];
    assert.equal(t2.to, "m_x/s_y");
    await c.call("outboxDone", { id: t2.id, ok: false, error: { code: "refused", message: "a DSH session writes to agents, not to sessions" } });
    await refusal;

    // No aided taking it: it fails in time, and is no longer handed out.
    await assert.rejects(tool.execute({ text: "anyone?" }, { agent: { id: "s_live" } }), (e: BridgeError) => e.code === "timeout");
    assert.deepEqual(((await c.call("outbox", { waitMs: 0 })).result as { sends: Send[] }).sends, []);
    // Not in a session, or empty: refused here.
    await assert.rejects(tool.execute({ text: "x" }, {}), /runs in a session/);
    await assert.rejects(tool.execute({ text: " " }, { agent: { id: "s_live" } }), (e: BridgeError) => e.code === "bad-request");
    // An answer to no send.
    assert.deepEqual((await c.call("outboxDone", { id: "out_nope", ok: true })).result, { found: false });
  } finally {
    c.close();
    c2.close();
    await server.close();
  }
});

test("the plugin registers aide_message_send where DSH has a tool registry, and removes it when disposed", async () => {
  const { apply } = await import("./index.ts");
  const registered: string[] = [];
  let disposed = 0;
  let cleanup: (() => Promise<void> | void) | undefined;
  const dsh = mkdtempSync(join(tmpdir(), "hmbt-"));
  const prev = process.env.DSH_HOME;
  process.env.DSH_HOME = dsh;
  try {
    apply({
      get: (n: string) =>
        n === "tools"
          ? {
              register: (d: { name: string }) => {
                registered.push(d.name);
                return () => void disposed++;
              },
            }
          : undefined,
      effect: (f: () => () => Promise<void> | void) => {
        cleanup = f();
      },
    });
    assert.deepEqual(registered, ["aide_message_send"]);
    // Runs in the Host whichever computer the session's commands run on (DSH 0.3.0's exec hosts).
    assert.equal(replyTool(new Outbox()).host, "independent");
    await cleanup?.();
    assert.equal(disposed, 1);
  } finally {
    if (prev === undefined) delete process.env.DSH_HOME;
    else process.env.DSH_HOME = prev;
  }
});

test("multibyte wrong token, oversized newline line, and disconnected outbox taker", async () => {
  const { server, r } = await started(new FakeHost());
  try {
    // 1. Multi-byte UTF-8 token with identical UTF-16 length (64) must not throw RangeError.
    const cBad = await client(r);
    const closedBad = new Promise((res) => cBad.socket.once("close", res));
    const res = await cBad.call("hello", {}, "é".repeat(r.token.length));
    assert.deepEqual(res.error, { code: "unauthorized", message: "wrong token" });
    await closedBad;

    // 2. Oversized single line WITH trailing newline must still be rejected.
    const raw: Socket = connect(r.endpoint);
    await new Promise<void>((res, rej) => raw.once("connect", res).once("error", rej));
    const rawClosed = new Promise((res) => raw.once("close", res));
    raw.write("x".repeat(300 * 1024) + "\n");
    await rawClosed;

    // 3. Disconnected socket waiting on outbox must not steal the next send.
    const dead = await client(r);
    void dead.call("outbox", { waitMs: 5000 });
    await new Promise((res) => setTimeout(res, 50));
    dead.close();
    await new Promise((res) => setTimeout(res, 50));

    const tool = replyTool(server.outbox);
    const sending = tool.execute({ text: "still here" }, { agent: { id: "s_live" } });
    const live = await client(r);
    try {
      const took = (await live.call("outbox", { waitMs: 2000 })).result as { sends: Send[] };
      assert.equal(took.sends.length, 1);
      assert.equal(took.sends[0].text, "still here");
      await live.call("outboxDone", { id: took.sends[0].id, ok: true, messageId: "m1", to: "c1" });
      assert.deepEqual(await sending, { message_id: "m1", to: "c1" });
    } finally {
      live.close();
    }
  } finally {
    await server.close();
  }
});


// DSH's workspace registry as @deepseek-ai/dsh-workspace keeps it, for what
// attach relies on: a path is its realpath, a missing folder is refused, and
// a session goes only in the workspace of the folder its header names.
function fakeRegistry(headers: Map<string, { cwd?: string; origin?: string }>) {
  const workspaces: { id: string; path: string; title: string; sessionIds: string[]; attachSession(id: string): Promise<void> }[] = [];
  const registry = {
    workspaces,
    async resolveByPath(path: string) {
      const real = realpathSync(path); // throws ENOENT as DSH's does
      return workspaces.find((w) => w.path === real);
    },
    async create(path: string, title?: string) {
      const real = realpathSync(path);
      const w = {
        id: `w${workspaces.length + 1}`,
        path: real,
        title: title ?? basename(real),
        sessionIds: [] as string[],
        async attachSession(id: string) {
          const h = headers.get(id);
          if (!h?.cwd || realpathSync(h.cwd) !== real) throw new Error(`session ${id} does not work in ${real}`);
          if (!w.sessionIds.includes(id)) w.sessionIds.push(id);
        },
      };
      workspaces.push(w);
      return w;
    },
  };
  return registry;
}

test("DshHost.attach: a session another DSH process wrote goes in its folder's workspace, made when there is none", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "hmbattach-")));
  const wt = join(root, "wt1");
  const proj = join(root, "proj");
  mkdirSync(wt);
  mkdirSync(proj);
  const headers = new Map<string, { cwd?: string; origin?: string }>([
    ["s_wt", { cwd: wt }],
    ["s_proj", { cwd: proj }],
    ["s_proj2", { cwd: proj }],
    ["s_sub", { cwd: proj, origin: "subagent" }],
    ["s_gone", { cwd: join(root, "removed") }],
    ["s_live", { cwd: proj }],
  ]);
  const registry = fakeRegistry(headers);
  const services: Record<string, unknown> = {
    workspaceRegistry: registry,
    sessions: { get: (id: string) => (id === "s_live" ? { header: headers.get(id) } : undefined) },
    sessionPersistence: { stat: async (id: string) => (id === "s_live" || !headers.has(id) ? undefined : { header: { id, createdAt: 1, ...headers.get(id) } }) },
    sessionController: { prompt: async () => {} },
  };
  const host = new DshHost({ get: (n) => services[n] }, "");

  // A worktree: its own workspace, made with the title Aide gives.
  assert.deepEqual(await host.attach("s_wt", "demo · Aide"), { workspaceId: "w1", path: wt, title: "demo · Aide", created: true, added: true });
  // A project folder the owner already has as a workspace: the session joins it.
  const existing = await registry.create(proj);
  const a = await host.attach("s_proj", "ignored");
  assert.deepEqual(a, { workspaceId: existing.id, path: proj, title: "proj", created: false, added: true });
  assert.deepEqual(existing.sessionIds, ["s_proj"]);
  // Again (the first answer was lost): nothing new.
  assert.deepEqual(await host.attach("s_proj"), { ...a, added: false });
  assert.equal((await host.attach("s_live")).added, true);
  assert.deepEqual(existing.sessionIds, ["s_proj", "s_live"]);

  // Not written yet, a subagent's, a removed folder.
  await assert.rejects(host.attach("s_new"), (e: BridgeError) => e.code === "not-found");
  await assert.rejects(host.attach("s_sub"), (e: BridgeError) => e.code === "bad-request");
  await assert.rejects(host.attach("s_gone"), (e: BridgeError) => e.code === "gone");
  assert.equal(registry.workspaces.length, 2, "no workspace for a refused session");

  // A profile without workspaces (DSH's acp) says so.
  await assert.rejects(new DshHost({ get: () => undefined }, "").attach("s_proj"), (e: BridgeError) => e.code === "unavailable");
  rmSync(root, { recursive: true, force: true });
});

// DSH 0.4.0's workspaces have no path but an environment, which has it, and
// take a session wherever it works, but not one another workspace has.
test("DshHost.attach on DSH 0.4.0: the folder from the workspace's environment; a session the owner moved stays where it is", async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "hmbattach-")));
  const workspaces: { id: string; defaultEnvironmentId: string; title: string; sessionIds: string[]; attachSession(id: string): Promise<void> }[] = [];
  const folders = new Map<string, string>();
  const resolveBySession = (id: string) => workspaces.find((w) => w.sessionIds.includes(id));
  const workspaceRegistry = {
    environments: { mainDirectory: (id: string) => folders.get(id) },
    resolveBySession,
    resolveByPath: async (path: string) => workspaces.find((w) => folders.get(w.defaultEnvironmentId) === path),
    async create(path: string, title?: string) {
      const n = workspaces.length + 1;
      folders.set(`env${n}`, path);
      const w = {
        id: `w${n}`,
        defaultEnvironmentId: `env${n}`,
        title: title ?? basename(path),
        sessionIds: [] as string[],
        async attachSession(id: string) {
          const owner = resolveBySession(id);
          if (owner && owner !== w) throw new Error(`WORKSPACE_SESSION_OWNED: workspace '${owner.id}' already accounts it`);
          if (!owner) w.sessionIds.unshift(id);
        },
      };
      workspaces.push(w);
      return w;
    },
  };
  const services: Record<string, unknown> = { workspaceRegistry, sessionPersistence: { stat: async (id: string) => ({ header: { id, cwd: root } }) } };
  const host = new DshHost({ get: (n) => services[n] }, "");
  assert.deepEqual(await host.attach("s1", "demo"), { workspaceId: "w1", path: root, title: "demo", created: true, added: true });
  const moved = await workspaceRegistry.create("/elsewhere");
  await moved.attachSession("s2");
  assert.deepEqual(await host.attach("s2"), { workspaceId: "w2", path: "/elsewhere", title: "elsewhere", created: false, added: false });
  assert.deepEqual(workspaces.map((w) => w.sessionIds), [["s1"], ["s2"]]);
  rmSync(root, { recursive: true, force: true });
});

test("attach over the wire: the title is one short line; DSH's refusal comes back with its code", async () => {
  const host = new FakeHost();
  const { server, r } = await started(host);
  const c = await client(r);
  try {
    const res = (await c.call("attach", { sessionId: "s1", title: "  demo\n  ·\tAide " + "x".repeat(200) })).result as Attached;
    assert.equal(res.workspaceId, "w1");
    assert.equal(host.attached[0].title, "demo · Aide " + "x".repeat(88));
    await c.call("attach", { sessionId: "s2", title: "   " });
    assert.deepEqual(host.attached[1], { sessionId: "s2" });
    assert.equal(((await c.call("attach", { sessionId: "../x" })).error as { code: string }).code, "bad-request");
    host.fail = new BridgeError("gone", "the folder is gone");
    assert.deepEqual((await c.call("attach", { sessionId: "s3" })).error, { code: "gone", message: "the folder is gone" });
  } finally {
    c.close();
    await server.close();
  }
});

// DSH's archive set as @deepseek-ai/dsh-workspace keeps it: an unknown
// session and an active one are refused with DSH's own errors, by name.
function fakeArchive(known: Set<string>, active: Set<string>) {
  const named = (name: string, message: string) => Object.assign(new Error(message), { name });
  const writes: string[][] = [];
  const reg = {
    archivedSessionIds: [] as string[],
    writes,
    async archiveSession(id: string, options?: { stopActivity?: boolean }) {
      if (options?.stopActivity) throw new Error("Aide never stops a session's work to archive it");
      if (reg.archivedSessionIds.includes(id)) return;
      if (!known.has(id)) throw named("WorkspaceUnknownSessionError", `cannot archive session '${id}': no such session`);
      if (active.has(id)) throw named("WorkspaceActiveSessionError", `cannot archive session '${id}': the session is active (turn)`);
      reg.archivedSessionIds = [...reg.archivedSessionIds, id];
      writes.push(reg.archivedSessionIds);
    },
    async unarchiveSession(id: string) {
      if (!reg.archivedSessionIds.includes(id)) return;
      reg.archivedSessionIds = reg.archivedSessionIds.filter((x) => x !== id);
      writes.push(reg.archivedSessionIds);
    },
  };
  return reg;
}

test("DshHost.archive: DSH's own registry archives and unarchives; an unknown or active session is refused with a code", async () => {
  const reg = fakeArchive(new Set(["s1", "s2", "s_busy"]), new Set(["s_busy"]));
  const host = new DshHost({ get: (n) => (n === "workspaceRegistry" ? reg : undefined) }, "");

  assert.deepEqual(await host.archive("s1", true), { archived: true, changed: true });
  assert.deepEqual(await host.archive("s1", true), { archived: true, changed: false });
  assert.deepEqual(await host.archive("s2", true), { archived: true, changed: true });
  assert.deepEqual(await host.archive("s1", false), { archived: false, changed: true });
  assert.deepEqual(await host.archive("s1", false), { archived: false, changed: false });
  assert.deepEqual(reg.archivedSessionIds, ["s2"]);
  assert.equal(reg.writes.length, 3, "DSH writes only what changed");

  await assert.rejects(host.archive("s_gone", true), (e: BridgeError) => e.code === "not-found");
  await assert.rejects(host.archive("s_busy", true), (e: BridgeError) => e.code === "busy");
  assert.deepEqual(reg.archivedSessionIds, ["s2"]);

  // Anything else DSH throws is a failure, with DSH's words.
  const broken = { ...reg, archiveSession: async () => Promise.reject(new Error("disk full")) };
  await assert.rejects(new DshHost({ get: () => broken }, "").archive("s1", true), (e: BridgeError) => e.code === "failed" && e.message.includes("disk full"));
  // A profile without workspaces, or an older registry without an archive, says so.
  await assert.rejects(new DshHost({ get: () => undefined }, "").archive("s1", true), (e: BridgeError) => e.code === "unavailable");
  await assert.rejects(new DshHost({ get: () => fakeRegistry(new Map()) }, "").archive("s1", true), (e: BridgeError) => e.code === "unavailable");
});

test("archive over the wire: archived must be a boolean; DSH's refusal comes back with its code", async () => {
  const host = new FakeHost();
  const { server, r } = await started(host);
  const c = await client(r);
  try {
    assert.deepEqual((await c.call("archive", { sessionId: "s1", archived: true })).result, { archived: true, changed: true });
    await c.call("archive", { sessionId: "s1", archived: false });
    assert.deepEqual(host.archives, [{ sessionId: "s1", archived: true }, { sessionId: "s1", archived: false }]);
    assert.equal(((await c.call("archive", { sessionId: "s1", archived: "yes" })).error as { code: string }).code, "bad-request");
    assert.equal(((await c.call("archive", { sessionId: "s1" })).error as { code: string }).code, "bad-request");
    assert.equal(((await c.call("archive", { sessionId: "../x", archived: true })).error as { code: string }).code, "bad-request");
    assert.equal(host.archives.length, 2);
    host.fail = new BridgeError("busy", "the session is active");
    assert.deepEqual((await c.call("archive", { sessionId: "s2", archived: true })).error, { code: "busy", message: "the session is active" });
  } finally {
    c.close();
    await server.close();
  }
});

test("a send aided took is handed out again when its connection closes before aided answers it (工单 #297 条目 31)", async () => {
  const { server, r } = await started(new FakeHost());
  try {
    const tool = replyTool(server.outbox);
    const sending = tool.execute({ text: "not lost" }, { agent: { id: "s_live" } });
    const first = await client(r);
    const took = ((await first.call("outbox", { waitMs: 2000 })).result as { sends: Send[] }).sends;
    assert.equal(took.length, 1);
    // Still taken while that connection lives.
    assert.deepEqual(((await first.call("outbox", { waitMs: 0 })).result as { sends: Send[] }).sends, []);
    const closed = new Promise((res) => first.socket.once("close", res));
    first.close();
    await closed;

    const again = await client(r);
    try {
      const retook = ((await again.call("outbox", { waitMs: 2000 })).result as { sends: Send[] }).sends;
      assert.deepEqual(retook, took);
      await again.call("outboxDone", { id: retook[0].id, ok: true, messageId: "m1", to: "c1" });
      assert.deepEqual(await sending, { message_id: "m1", to: "c1" });
      // Answered: gone for good.
      assert.deepEqual(((await again.call("outbox", { waitMs: 0 })).result as { sends: Send[] }).sends, []);
    } finally {
      again.close();
    }
  } finally {
    await server.close();
  }
});
