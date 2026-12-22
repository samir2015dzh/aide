import { clone, create, type MessageInitShape } from "@bufbuild/protobuf";
import { timestampDate, timestampFromMs } from "@bufbuild/protobuf/wkt";
import type { ConnectRouter } from "@connectrpc/connect";
import { connectNodeAdapter } from "@connectrpc/connect-node";
import { LocalService, QueryWorkResponseSchema, WatchResponseSchema, WatchSessionsResponseSchema, type WatchResponse, type WatchSessionsResponse } from "@aide/proto/local";
import { SessionCursorSchema, SessionEventSchema, SessionSchema, type Session, type SessionCursor, type SessionEvent } from "@aide/proto/session";
import fs from "node:fs";
import http from "node:http";
import { ids, smallConversation, world, type World } from "./world";

// A stand-in for aided on a Unix socket, serving the benchmark's world
// (world.ts) with the calls the main window makes (Watch above all). While live, it changes
// sessions as a busy owner's machines do: a running session every 100 ms
// (aided pushes at most that often), and the long running conversation
// grows: for 5 s by an event every 250 ms, then for 5 s by a reply written
// as drafts every 100 ms (docs/reply-streaming.md), stored when it is done.

// sent: every message sent to a session, in order (answered after 300 ms, as a busy machine does; the session unchanged).
// updated: every agent CLI update asked for (工单 #178; its updater "runs" at once, as Codex's would print).
export type Daemon = {
  socket: string;
  world: World;
  sent: { sessionId: string; text: string }[];
  updated: { machineId: string; name: string }[];
  live: (on: boolean) => void;
  close: () => Promise<void>;
};

const tsMs = (s: Session) => (s.updatedAt ? timestampDate(s.updatedAt).getTime() : 0);
const newestFirst = (a: Session, b: Session) => tsMs(b) - tsMs(a) || (a.sessionId < b.sessionId ? 1 : -1);

/** Queue-backed stream: push() feeds the generator until the call ends. */
function channel<T>(signal: AbortSignal) {
  const queue: T[] = [];
  let wake: (() => void) | undefined;
  return {
    push(v: T) {
      queue.push(v);
      wake?.();
    },
    async *drain(): AsyncGenerator<T> {
      while (!signal.aborted) {
        while (queue.length) yield queue.shift()!;
        await new Promise<void>((r) => {
          wake = r;
          signal.addEventListener("abort", () => r(), { once: true });
        });
        wake = undefined;
      }
    },
  };
}

export async function startDaemon(socket: string): Promise<Daemon> {
  const w = world();
  const sent: Daemon["sent"] = [];
  const updated: Daemon["updated"] = [];
  const watchers = new Set<(m: WatchSessionsResponse) => void>();
  const screens = new Set<(m: WatchResponse) => void>();
  const followers = new Map<string, Set<(e: SessionEvent) => void>>();
  const events = (id: string) => {
    let evs = w.events.get(id);
    if (!evs) w.events.set(id, (evs = smallConversation(w.sessions.get(id)!)));
    return evs;
  };

  const page = (limit: number, before?: SessionCursor) => {
    const all = [...w.sessions.values()].sort(newestFirst);
    const from = before ? all.findIndex((s) => newestFirst(s, cursorSession(before)) > 0) : 0;
    const list = from < 0 ? [] : all.slice(from, from + (limit || 50));
    const last = list.at(-1);
    const more = from >= 0 && from + list.length < all.length;
    return { sessions: list, unreachable: [], next: more && last ? create(SessionCursorSchema, { updatedAt: last.updatedAt, sessionId: last.sessionId }) : undefined };
  };

  const routes = (router: ConnectRouter) =>
    router.service(LocalService, {
      getStatus: () => w.status,
      listMachines: () => ({ machines: w.machines }),
      listClients: () => ({ clients: w.clients }),
      listProjects: () => ({ projects: w.projects, unreachable: [] }),
      listDevices: () => ({ devices: w.devices }),
      listSessions: (req) => page(req.limit, req.before),
      listHeldMessages: () => ({ messages: [], unreachable: [] }),
      updateMachineAgent: (req) => {
        updated.push({ machineId: req.machineId, name: req.name });
        return { succeeded: true, command: `${req.name} update`, output: "Updating Codex…\nnpm warn: a deprecated dependency\nUpdated to 1.1.0\n", version: "1.1.0" };
      },
      sendMessage: async (req) => {
        sent.push({ sessionId: req.sessionId, text: req.text });
        await new Promise((r) => setTimeout(r, 300));
        return { session: w.sessions.get(req.sessionId) };
      },
      listExecLog: () => ({ entries: w.execLog, unreachable: [] }),
      listPersonas: () => ({ personas: [] }),
      openDirectRoom: (req) => {
        const hit = w.directRooms.get(req.clientId);
        return { room: hit?.room };
      },
      listRoomMessages: (req) => {
        const hit = [...w.directRooms.values()].find((x) => x.room.roomId === req.roomId);
        return { room: hit?.room, messages: hit?.messages ?? [] };
      },
      async *watch(_req, ctx) {
        const ch = channel<WatchResponse>(ctx.signal);
        screens.add(ch.push);
        const beat = setInterval(() => ch.push(create(WatchResponseSchema, {})), 15_000);
        ctx.signal.addEventListener("abort", () => {
          screens.delete(ch.push);
          clearInterval(beat);
        });
        const first = page(50);
        yield create(WatchResponseSchema, {
          reset: true, status: w.status, machines: w.machines, clients: w.clients, projects: w.projects, devices: w.devices, sessions: first.sessions, next: first.next,
        });
        yield* ch.drain();
      },
      async *watchSessions(_req, ctx) {
        const ch = channel<WatchSessionsResponse>(ctx.signal);
        watchers.add(ch.push);
        ctx.signal.addEventListener("abort", () => watchers.delete(ch.push));
        yield create(WatchSessionsResponseSchema, { machinesChanged: true, unreachable: [] });
        yield* ch.drain();
      },
      async *streamSessionEvents(req, ctx) {
        const evs = events(req.sessionId);
        const ch = channel<SessionEvent>(ctx.signal);
        if (req.follow) {
          const set = followers.get(req.sessionId) ?? new Set();
          followers.set(req.sessionId, set);
          set.add(ch.push);
          ctx.signal.addEventListener("abort", () => set.delete(ch.push));
        }
        for (const e of evs) if (e.seq > req.afterSeq) yield e;
        if (req.follow) yield* ch.drain();
      },
      listSessionEvents: (req) => {
        const all = events(req.sessionId).filter((e) => e.seq > req.afterSeq && (req.beforeSeq === 0n || e.seq < req.beforeSeq));
        const limit = req.limit || 50;
        const page = req.afterSeq > 0n ? all.slice(0, limit) : all.slice(-limit);
        return { events: page, hasMoreBefore: page.length > 0 && page[0] !== events(req.sessionId)[0], hasMoreAfter: page.at(-1) !== all.at(-1) };
      },
      queryWork: (req) => {
        // By day, agent and machine from the first day asked, as aided counts (usageRequest); an agent's work on one machine (工单 #142).
        const [y, m, d] = req.firstDay.split("-").map(Number);
        const first = new Date(y, m - 1, d).getTime();
        const days = w.usage
          .map((x) => {
            const [a, b, c] = x.date.split("-").map(Number);
            return { ...x, bucket: Math.round((new Date(a, b - 1, c).getTime() - first) / 86_400_000) };
          })
          .filter((x) => x.bucket >= 0 && x.bucket < req.days);
        const group = (agent: string) => ({ agent, machineId: w.machines[agent.length % w.machines.length]?.machineId ?? "" });
        return create(QueryWorkResponseSchema, {
          turns: days.map((x) => ({ bucket: x.bucket, group: group(x.agent), turns: x.sessions, inputTokens: x.inputTokens, outputTokens: x.outputTokens })),
          sessions: days.map((x) => ({ bucket: x.bucket, group: group(x.agent), sessions: x.sessions })),
        });
      },
    });

  // Windows has no Unix sockets for Node: a named pipe of its own instead, which the app takes as given (main/paths.ts).
  if (process.platform === "win32" && !socket.startsWith("\\\\.\\pipe\\")) socket = `\\\\.\\pipe\\aide-perf-${process.pid}-${Date.now()}`;
  else fs.rmSync(socket, { force: true });
  const server = http.createServer(connectNodeAdapter({ routes }));
  await new Promise<void>((r) => server.listen(socket, r));

  // Live changes.
  const running = [...w.sessions.values()].filter((s) => s.progress?.turnStartedAt && s.sessionId !== ids.bigLive).map((s) => s.sessionId);
  let timers: NodeJS.Timeout[] = [];
  let turn = 0;
  let step = 0;
  let draft = "";
  let pieces = 0;
  const writing = () => step % 40 >= 20;
  const touch = (id: string, seq?: bigint) => {
    const next = clone(SessionSchema, w.sessions.get(id)!);
    next.updatedAt = timestampFromMs(Date.now());
    next.progress!.lastEventSeq = seq ?? next.progress!.lastEventSeq + 1n;
    next.progress!.currentTool = `step ${step}`;
    w.sessions.set(id, next);
    return next;
  };
  const dirty = new Set<string>();
  const live = (on: boolean) => {
    timers.forEach(clearInterval);
    timers = [];
    if (!on) return;
    timers.push(
      setInterval(() => {
        dirty.add(running[turn++ % running.length]);
        const changed = [...dirty].map((id) => touch(id, id === ids.bigLive ? events(id).at(-1)!.seq : undefined));
        dirty.clear();
        const m = create(WatchSessionsResponseSchema, { sessions: changed });
        watchers.forEach((f) => f(m));
        const sm = create(WatchResponseSchema, { sessions: changed });
        screens.forEach((f) => f(sm));
      }, 100),
      setInterval(() => {
        if (!writing()) return;
        const piece = [`检查 \`sessions.ts\` 的第 ${step} 处，`, "**这里** 要改成按块渲染：\n\n", "| 文件 | 改动 |\n|---|---|\n| a.ts | 新增 |\n\n", "然后继续。\n\n"][pieces++ % 4];
        draft += piece;
        const e = create(SessionEventSchema, { kind: { case: "agentDraft", value: { text: piece } } });
        followers.get(ids.bigLive)?.forEach((f) => f(e));
      }, 100),
      setInterval(() => {
        const evs = events(ids.bigLive);
        const seq = evs.at(-1)!.seq + 1n;
        step++;
        if (writing()) return;
        const callId = `live-${step >> 1}`;
        const written = draft;
        draft = "";
        const kind: MessageInitShape<typeof SessionEventSchema>["kind"] =
          written
            ? { case: "agentMessage", value: { text: written } }
            : step % 2
              ? { case: "toolCall", value: { callId, kind: "read", name: "Read", summary: `Read packages/core/src/live${step}.ts` } }
              : step % 20 === 0
                ? { case: "agentMessage", value: { text: `进度：已经处理了 **${step}** 个文件，继续检查 \`sessions.ts\`。` } }
                : { case: "toolResult", value: { callId: `live-${(step - 1) >> 1}`, summary: `ok\n`.repeat(3) } };
        const e = create(SessionEventSchema, { seq, ts: timestampFromMs(Date.now()), turnId: "t", kind });
        evs.push(e);
        followers.get(ids.bigLive)?.forEach((f) => f(e));
        dirty.add(ids.bigLive);
      }, 250),
    );
  };

  return {
    socket,
    world: w,
    sent,
    updated,
    live,
    close: () => {
      live(false);
      server.closeAllConnections();
      return new Promise((r) => server.close(() => r()));
    },
  };
}

function cursorSession(c: SessionCursor): Session {
  return create(SessionSchema, { sessionId: c.sessionId, updatedAt: c.updatedAt });
}
