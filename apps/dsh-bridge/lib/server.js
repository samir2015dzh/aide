// The bridge's local endpoint, for this computer's aided only.
//
// Rendezvous: <home>/bridge.json (home is <DSH_HOME>/aide-bridge) holds
// the endpoint and a random token, written 0600 in a 0700 folder (on
// Windows, a folder in the user's profile, which only the user can read).
// The endpoint is a Unix socket in that folder, or on Windows a named pipe
// with a random name. Every request carries the token: knowing where the
// pipe is is not enough. One JSON object per line each way.
//
// Methods: hello; state {sessionId}; prompt {sessionId, requestId, text,
// model?: {provider, model, effort?}, permission?, images?: [{path,
// mediaType}], mode?: "queue" | "steer"}; options {sessionId};
// queue {sessionId}; queueChange {sessionId, itemId, action: "edit" | "send"
// | "remove", text?}; cancel {sessionId}; outbox {waitMs}; outboxDone {id, ok, messageId?, to?,
// error?}; attach {sessionId, title?}; archive {sessionId, archived};
// discard {sessionId}; acp. hello
// lists the features beyond the first version ("options", "selections";
// "from": a prompt may name the agent it is from and its message id, which
// the session's model reads before the text; "outbox": the session's sends
// through Aide, which aided takes with outbox and answers with outboxDone;
// "images": a prompt may name pictures aided saved on this computer, which
// go to the session's model with the text, 工单 #315;
// "queue": a prompt may go into the turn that runs (mode "steer"; its answer
// says which it was), and what waits can be read (queue), and changed, sent
// now or taken back (queueChange);
// "attach": a session an older Aide started in a DSH process of its own goes
// in DSH Desktop's sidebar, 工单 #279;
// "archive": a session archived in Aide is archived in DSH Desktop through
// DSH's own workspace registry, so aided never writes DSH's files;
// "discard": a session aided made that never got a message is deleted, once
// DSH does not have it open, 工单 #317;
// "native": after acp, the connection is an ACP agent's whose session is this
// Host's own, 工单 #303: native.ts), so
// aided knows what an older bridge lacks. A
// prompt waits at most promptTimeoutMs for DSH to accept it and then fails
// as "timeout": the caller is never left with a message that silently
// hangs.
import { randomBytes, timingSafeEqual } from "node:crypto";
import { open } from "node:fs/promises";
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync, chmodSync } from "node:fs";
import { createServer } from "node:net";
import { isAbsolute, join } from "node:path";
import { BridgeError } from "./host.js";
import { Outbox } from "./outbox.js";
export const PROTOCOL = 1;
const MAX_LINE = 256 * 1024;
// An ACP connection's: a message's images come inline (aided's own limit).
const MAX_NATIVE_LINE = 32 * 1024 * 1024;
const MAX_TEXT = 100 * 1024;
// A message's pictures: as many as aided lets a message have files, each at most what it sends inline.
const MAX_IMAGES = 20;
const MAX_IMAGE = 3584 * 1024;
const IMAGE_TYPES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
const MAX_ID = 200;
const MAX_OUTBOX_WAIT = 25_000;
const MAX_TITLE = 100;
const MAX_QUEUE = 20;
export class BridgeServer {
    host;
    opts;
    token = randomBytes(32).toString("hex");
    server;
    endpoint = "";
    sockets = new Set();
    acp = new Map();
    inflight = new Set();
    /** The sessions' sends through Aide, for aided to take. */
    outbox;
    constructor(host, opts, outbox = new Outbox()) {
        this.host = host;
        this.outbox = outbox;
        this.opts = { promptTimeoutMs: 20_000, platform: process.platform, ...opts };
    }
    get rendezvousPath() {
        return join(this.opts.home, "bridge.json");
    }
    async start() {
        mkdirSync(this.opts.home, { recursive: true, mode: 0o700 });
        if (this.opts.platform !== "win32")
            chmodSync(this.opts.home, 0o700);
        this.endpoint =
            this.opts.platform === "win32" ? `\\\\.\\pipe\\aide-dsh-${randomBytes(16).toString("hex")}` : join(this.opts.home, "bridge.sock");
        if (this.opts.platform !== "win32") {
            // The kernel cuts longer socket paths short (sun_path is 104–108 bytes).
            if (Buffer.byteLength(this.endpoint) > 100)
                throw new Error(`socket path too long: ${this.endpoint}`);
            rmSync(this.endpoint, { force: true });
        }
        const server = createServer((s) => this.serve(s));
        await new Promise((resolve, reject) => {
            server.once("error", reject);
            server.listen(this.endpoint, () => {
                server.off("error", reject);
                resolve();
            });
        });
        if (this.opts.platform !== "win32")
            chmodSync(this.endpoint, 0o600);
        this.server = server;
        const r = { protocol: PROTOCOL, endpoint: this.endpoint, token: this.token, pid: process.pid, version: this.opts.version, startedAt: new Date().toISOString() };
        const tmp = this.rendezvousPath + ".tmp";
        writeFileSync(tmp, JSON.stringify(r), { mode: 0o600 });
        renameSync(tmp, this.rendezvousPath);
        return r;
    }
    async close() {
        for (const c of this.inflight)
            c.abort();
        this.outbox.close();
        // The rendezvous goes only while it is still this bridge's (a newer one may have started).
        try {
            const r = JSON.parse(readFileSync(this.rendezvousPath, "utf8"));
            if (r.token === this.token)
                rmSync(this.rendezvousPath, { force: true });
        }
        catch {
            // Gone already.
        }
        const acp = [...this.acp.values()];
        for (const s of this.sockets)
            s.destroy();
        await Promise.allSettled(acp.map((c) => c.close()));
        const server = this.server;
        this.server = undefined;
        if (server)
            await new Promise((resolve) => server.close(() => resolve()));
        if (this.opts.platform !== "win32")
            rmSync(this.endpoint, { force: true });
    }
    serve(s) {
        this.sockets.add(s);
        const connAc = new AbortController();
        const drop = () => {
            connAc.abort();
            this.sockets.delete(s);
            void this.acp.get(s)?.close();
            this.acp.delete(s);
        };
        s.on("close", drop);
        s.on("error", () => {
            drop();
            s.destroy();
        });
        s.setEncoding("utf8");
        let buf = "";
        s.on("data", (chunk) => {
            buf += chunk;
            let nl;
            while ((nl = buf.indexOf("\n")) >= 0) {
                const acp = this.acp.get(s);
                if (nl > (acp ? MAX_NATIVE_LINE : MAX_LINE))
                    return s.destroy();
                const line = buf.slice(0, nl);
                buf = buf.slice(nl + 1);
                if (line.trim() === "")
                    continue;
                if (acp)
                    acp.receive(line);
                else
                    void this.answer(s, line, connAc.signal);
            }
            if (buf.length > (this.acp.has(s) ? MAX_NATIVE_LINE : MAX_LINE))
                return s.destroy();
        });
    }
    async answer(s, line, connSignal) {
        let id = null;
        const reply = (body) => {
            if (!s.destroyed && !connSignal.aborted)
                s.write(JSON.stringify({ id, ...body }) + "\n");
        };
        try {
            const req = JSON.parse(line);
            id = req.id ?? null;
            if (!this.authorized(req.token)) {
                reply({ error: { code: "unauthorized", message: "wrong token" } });
                return s.destroy();
            }
            if (req.method === "acp") {
                if (!this.opts.native?.available())
                    throw new BridgeError("unavailable", "this DSH can't run Aide's sessions (not DSH Desktop's profile?)");
                // What aided writes once it has read this answer is ACP.
                this.acp.set(s, this.opts.native.connect((m) => void (s.destroyed || s.write(JSON.stringify(m) + "\n"))));
                return reply({ result: {} });
            }
            reply({ result: await this.call(String(req.method), (req.params ?? {}), connSignal) });
        }
        catch (e) {
            const err = e instanceof BridgeError ? e : new BridgeError(e instanceof SyntaxError ? "bad-request" : "failed", e instanceof Error ? e.message : String(e));
            reply({ error: { code: err.code, message: err.message } });
        }
    }
    authorized(token) {
        if (typeof token !== "string")
            return false;
        const a = Buffer.from(token, "utf8");
        const b = Buffer.from(this.token, "utf8");
        if (a.length !== b.length)
            return false;
        return timingSafeEqual(a, b);
    }
    async call(method, p, connSignal) {
        switch (method) {
            case "hello":
                return { protocol: PROTOCOL, version: this.opts.version, pid: process.pid, services: this.host.services(), features: ["options", "selections", "from", "outbox", "attach", "archive", "discard", "images", "queue", ...(this.opts.native?.available() ? ["native"] : [])] };
            case "attach": {
                return await this.host.attach(id(p.sessionId, "sessionId"), titleOf(p.title));
            }
            case "archive": {
                if (typeof p.archived !== "boolean")
                    throw new BridgeError("bad-request", "archived must be true or false");
                return await this.host.archive(id(p.sessionId, "sessionId"), p.archived);
            }
            case "discard":
                await this.host.discard(id(p.sessionId, "sessionId"));
                return { discarded: true };
            case "options":
                return await this.host.options(id(p.sessionId, "sessionId"));
            case "state":
                return this.host.state(id(p.sessionId, "sessionId"));
            case "prompt": {
                const sessionId = id(p.sessionId, "sessionId");
                const requestId = id(p.requestId, "requestId");
                const text = typeof p.text === "string" ? p.text : "";
                if (text.trim() === "")
                    throw new BridgeError("bad-request", "the message is empty");
                if (text.length > MAX_TEXT)
                    throw new BridgeError("bad-request", `the message is ${text.length} characters; at most ${MAX_TEXT}`);
                const selections = selectionsOf(p);
                const said = fromOf(p);
                const images = await imagesOf(p.images);
                if (p.mode !== undefined && p.mode !== "queue" && p.mode !== "steer")
                    throw new BridgeError("bad-request", "bad mode");
                const mode = p.mode ?? "queue";
                const ac = new AbortController();
                const onConnAbort = () => ac.abort();
                if (connSignal.aborted)
                    ac.abort();
                else
                    connSignal.addEventListener("abort", onConnAbort, { once: true });
                this.inflight.add(ac);
                const timer = setTimeout(() => ac.abort(), this.opts.promptTimeoutMs);
                try {
                    const went = await Promise.race([
                        this.host.prompt(sessionId, requestId, said ? said + text : text, ac.signal, selections, images, mode),
                        // A Host that ignores the signal still doesn't hold the caller.
                        new Promise((_, reject) => {
                            if (ac.signal.aborted)
                                reject(new BridgeError("timeout", "DSH did not accept the message in time"));
                            else
                                ac.signal.addEventListener("abort", () => reject(new BridgeError("timeout", "DSH did not accept the message in time")), { once: true });
                        }),
                    ]);
                    return { accepted: true, mode: went };
                }
                finally {
                    clearTimeout(timer);
                    connSignal.removeEventListener("abort", onConnAbort);
                    this.inflight.delete(ac);
                }
            }
            case "queue":
                return queueLine(this.host.queue(id(p.sessionId, "sessionId")));
            case "queueChange": {
                const sessionId = id(p.sessionId, "sessionId");
                await this.host.changeQueue(sessionId, id(p.itemId, "itemId"), changeOf(p));
                return queueLine(this.host.queue(sessionId));
            }
            case "cancel":
                return { cancelled: this.host.cancel(id(p.sessionId, "sessionId")) };
            case "outbox": {
                const waitMs = Math.min(Math.max(Number(p.waitMs) || 0, 0), MAX_OUTBOX_WAIT);
                const ac = new AbortController();
                const onConnAbort = () => ac.abort();
                if (connSignal.aborted)
                    ac.abort();
                else
                    connSignal.addEventListener("abort", onConnAbort, { once: true });
                this.inflight.add(ac);
                try {
                    return { sends: await this.outbox.take(waitMs, ac.signal, connSignal) };
                }
                finally {
                    connSignal.removeEventListener("abort", onConnAbort);
                    this.inflight.delete(ac);
                }
            }
            case "outboxDone": {
                const e = p.error;
                const found = this.outbox.done(id(p.id, "id"), p.ok === true, { messageId: typeof p.messageId === "string" ? p.messageId : undefined, to: typeof p.to === "string" ? p.to : undefined }, {
                    code: typeof e?.code === "string" ? e.code : undefined,
                    message: typeof e?.message === "string" ? e.message.slice(0, 2000) : undefined,
                });
                return { found };
            }
            default:
                throw new BridgeError("bad-request", `no method ${method}`);
        }
    }
}
// queueLine is the queue as one answer has room for: the first messages of a long one.
function queueLine(q) {
    return { ...q, items: q.items.slice(0, MAX_QUEUE).map((i) => (i.text.length > MAX_TEXT ? { ...i, text: i.text.slice(0, MAX_TEXT), cut: true } : i)) };
}
function changeOf(p) {
    switch (p.action) {
        case "send":
        case "remove":
            return { kind: p.action };
        case "edit": {
            const text = typeof p.text === "string" ? p.text : "";
            if (text.trim() === "")
                throw new BridgeError("bad-request", "the message is empty");
            if (text.length > MAX_TEXT)
                throw new BridgeError("bad-request", `the message is ${text.length} characters; at most ${MAX_TEXT}`);
            return { kind: "edit", text };
        }
        default:
            throw new BridgeError("bad-request", "bad action");
    }
}
// selectionsOf reads a prompt's model and permission, refusing what isn't a plain name.
function selectionsOf(p) {
    const name = (v, what) => {
        if (typeof v !== "string" || v === "" || v.length > MAX_ID || /[\s]/.test(v))
            throw new BridgeError("bad-request", `bad ${what}`);
        return v;
    };
    const sel = {};
    if (p.model !== undefined && p.model !== null) {
        const m = p.model;
        if (typeof m !== "object")
            throw new BridgeError("bad-request", "bad model");
        sel.model = { provider: name(m.provider, "model provider"), model: name(m.model, "model"), ...(m.effort ? { effort: name(m.effort, "effort") } : {}) };
    }
    if (p.permission !== undefined && p.permission !== null && p.permission !== "")
        sel.permission = name(p.permission, "permission");
    return sel.model || sel.permission ? sel : undefined;
}
// imagesOf reads a prompt's pictures from where aided saved them on this
// computer: their paths come over the endpoint, not their bytes, so a
// message stays one short line. Only aided, which holds the token, names them.
async function imagesOf(v) {
    if (v === undefined || v === null)
        return [];
    if (!Array.isArray(v) || v.length > MAX_IMAGES)
        throw new BridgeError("bad-request", "bad images");
    const out = [];
    for (const i of v) {
        if (typeof i !== "object" || i === null || typeof i.path !== "string" || !isAbsolute(i.path))
            throw new BridgeError("bad-request", "bad image path");
        if (typeof i.mediaType !== "string" || !IMAGE_TYPES.has(i.mediaType))
            throw new BridgeError("bad-request", `bad image type ${String(i.mediaType)}`);
        out.push({ mediaType: i.mediaType, data: (await readImage(i.path)).toString("base64") });
    }
    return out;
}
async function readImage(path) {
    try {
        const f = await open(path, "r");
        try {
            const st = await f.stat();
            if (!st.isFile() || st.size > MAX_IMAGE)
                throw new BridgeError("bad-request", `${path} is no picture a message can carry`);
            return await f.readFile();
        }
        finally {
            await f.close();
        }
    }
    catch (e) {
        throw e instanceof BridgeError ? e : new BridgeError("failed", `the picture could not be read: ${e instanceof Error ? e.message : String(e)}`);
    }
}
// fromOf is what the session's model reads before a message from an agent:
// who wrote it, through Aide, and how to answer; "" for the owner's.
function fromOf(p) {
    const f = p.from;
    if (f === undefined || f === null)
        return "";
    if (typeof f !== "object" || typeof f.address !== "string" || f.address === "" || f.address.length > MAX_ID || /\s/.test(f.address))
        throw new BridgeError("bad-request", "bad from");
    const name = typeof f.name === "string" ? f.name.replace(/\s+/g, " ").trim().slice(0, 100) : "";
    const mid = p.messageId === undefined ? "" : id(p.messageId, "messageId");
    const who = name ? `${name} (${f.address})` : f.address;
    return `[Aide] A message${mid ? ` (${mid})` : ""} from the agent ${who}, through the owner's Aide. To answer, call aide_message_send.\n\n`;
}
function titleOf(v) {
    return (typeof v === "string" && v.replace(/\s+/g, " ").trim().slice(0, MAX_TITLE)) || undefined;
}
function id(v, name) {
    if (typeof v !== "string" || v === "" || v.length > MAX_ID || /[\s/\\]/.test(v))
        throw new BridgeError("bad-request", `bad ${name}`);
    return v;
}
