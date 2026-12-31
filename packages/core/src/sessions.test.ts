import { create } from "@bufbuild/protobuf";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { DiffStatSchema, FailureKind, FailureSchema, MessageRoute, QueuedMessageSchema, SessionCursorSchema, SessionSeenSchema, SendMode, SessionStatus, SteerSupport, UsageSchema, type Session } from "@aide/proto/session";
import { describe, expect, test } from "vitest";
import {
  createdDate,
  currentTurn,
  dateOf,
  dayOf,
  isFailed,
  mergeSessions,
  needsAttention,
  openedNews,
  pendingQuestion,
  queuedRoute,
  relistedCursor,
  searchSessions,
  sendMode,
  sendWays,
  sessionFilter,
  sessionSections,
  sessionView,
  statusOf,
  todayStats,
  updatedDate,
} from "./sessions";
import { ask, now, progressOf, session } from "./testing";

const ids = (list: Session[]) => list.map((s) => s.sessionId);

describe("the way a message goes while a turn runs (工单 #302)", () => {
  const s = (status: SessionStatus, steer: SteerSupport) => Object.assign(session("s", status), { steer });
  test("a choice only while a turn runs on a machine that knows it", () => {
    expect(sendWays(s(SessionStatus.RUNNING, SteerSupport.YES))).toEqual({ steer: true });
    expect(sendWays(s(SessionStatus.RUNNING, SteerSupport.AGENT_CANNOT))).toEqual({ steer: false, why: "agent" });
    expect(sendWays(s(SessionStatus.RUNNING, SteerSupport.OTHERS_TURN))).toEqual({ steer: false, why: "turn" });
    expect(sendWays(s(SessionStatus.RUNNING, SteerSupport.UNSPECIFIED))).toBeUndefined(); // an older machine
    for (const st of [SessionStatus.IDLE, SessionStatus.PREPARING, SessionStatus.WAITING_INPUT]) {
      expect(sendWays(s(st, SteerSupport.YES))).toBeUndefined();
    }
  });
  test("no choice asks the machine for nothing", () => {
    expect([sendMode("steer"), sendMode("queue"), sendMode(undefined)]).toEqual([SendMode.STEER, SendMode.QUEUE, SendMode.UNSPECIFIED]);
  });
  test("what the answered session says became of a message", () => {
    const at = session("s", SessionStatus.RUNNING);
    at.queuedMessages = [create(QueuedMessageSchema, { clientMessageIds: ["a", "b"], route: MessageRoute.STEER_FAILED })];
    expect([queuedRoute(at, "b"), queuedRoute(at, "c"), queuedRoute(undefined, "a")]).toEqual([MessageRoute.STEER_FAILED, MessageRoute.UNSPECIFIED, MessageRoute.UNSPECIFIED]);
  });
});

describe("session list", () => {
  test("by status (the default): needs you, running, done; archived only on request, last", () => {
    const waiting = session("w", SessionStatus.WAITING_INPUT, { updated: -600 });
    ask(waiting);
    const all = [
      session("today", SessionStatus.IDLE, { updated: -3600 }),
      session("old", SessionStatus.IDLE, { updated: -30 * 86400 }),
      session("run", SessionStatus.RUNNING),
      session("crash", SessionStatus.CRASHED, { updated: -120 }),
      waiting,
      session("arch", SessionStatus.ARCHIVED, { updated: -100 }),
    ];
    const secs = sessionSections(all, sessionView(), { archived: false, now });
    expect(secs.map((s) => s.key)).toEqual(["attention", "active", "done"]);
    // Each section by last activity, newest first: the failure was active after the question.
    expect(ids(secs[0].sessions)).toEqual(["crash", "w"]);
    expect(ids(secs[2].sessions)).toEqual(["today", "old"]);

    const withArchived = sessionSections(all, sessionView(), { archived: true, now });
    expect(withArchived.at(-1)).toMatchObject({ grouping: "archived", key: "archived" });
    expect(ids(withArchived.at(-1)!.sessions)).toEqual(["arch"]);

    // Oldest first turns each section around; the states keep their order.
    const oldest = sessionSections(all, sessionView({ newestFirst: false }), { archived: false, now });
    expect(oldest.map((s) => s.key)).toEqual(["attention", "active", "done"]);
    expect(ids(oldest[0].sessions)).toEqual(["w", "crash"]);
    // Also two of the same second.
    const twins = ["a", "b"].map((id) => session(id, SessionStatus.IDLE, { updated: -5 }));
    const order = (newestFirst: boolean) => ids(sessionSections(twins, sessionView({ newestFirst }), { archived: false, now }).flatMap((x) => x.sessions));
    expect(order(false)).toEqual(order(true).reverse());
  });

  test("by status, an unopened result has its own section, after what needs you, until it is opened", () => {
    const done = (id: string, turns: number, seen: number | undefined, updated = 0) => {
      const s = session(id, SessionStatus.IDLE, { updated });
      progressOf(s).turnCount = turns;
      if (seen !== undefined) s.seen = create(SessionSeenSchema, { turns: seen });
      return s;
    };
    const news = done("new", 2, 1, -10);
    const failed = done("fail", 2, 1);
    progressOf(failed).lastFailure = create(FailureSchema, { kind: FailureKind.NETWORK });
    const run = session("run", SessionStatus.RUNNING);
    progressOf(run).turnCount = 1;
    run.seen = create(SessionSeenSchema, { turns: 0 }); // a new turn on an unopened one: at work
    const all = [news, failed, run, done("opened", 2, 2), done("older", 2, undefined)];
    const secs = sessionSections(all, sessionView(), { archived: false, now });
    expect(secs.map((s) => [s.key, ids(s.sessions)])).toEqual([["attention", ["fail"]], ["unseen", ["new"]], ["active", ["run"]], ["done", ["opened", "older"]]]);
    expect(openedNews(news)).toBe("2/");
    expect(openedNews(done("older", 2, undefined))).toBe(""); // its machine keeps nothing seen
    // Its machine lost: still there, as it last was.
    expect(statusOf({ ...news, status: SessionStatus.UNSPECIFIED }, () => news)).toBe("unseen");
    // Opened on any device: done.
    expect(statusOf({ ...news, seen: create(SessionSeenSchema, { turns: 2 }) })).toBe("done");
    // A question the owner was not at yet is news to a page in front of the owner; once there, not.
    const q = session("q", SessionStatus.WAITING_INPUT);
    ask(q, "q7");
    q.seen = create(SessionSeenSchema, { questionId: "q7" });
    expect(openedNews(q)).toBe("0/q7");
    q.seen = create(SessionSeenSchema, { questionId: "q7", questionPresent: true });
    expect(openedNews(q)).toBe("");
  });

  test("by status, the sidebar keeps the running section while nothing runs, empty; with no session, none", () => {
    const done = session("d", SessionStatus.IDLE);
    const waiting = session("w", SessionStatus.WAITING_INPUT);
    ask(waiting);
    const keep = (list: Session[], view = sessionView()) => sessionSections(list, view, { archived: true, now, alwaysActive: true }).map((s) => [s.key, ids(s.sessions)]);
    expect(keep([done])).toEqual([["active", []], ["done", ["d"]]]);
    expect(keep([waiting, done])).toEqual([["attention", ["w"]], ["active", []], ["done", ["d"]]]);
    expect(keep([])).toEqual([]);
    expect(keep([session("a", SessionStatus.ARCHIVED)])).toEqual([["archived", ["a"]]]);
    // Other groupings, and without the option, have no empty section.
    expect(keep([done], sessionView({ group: "agent" }))).toEqual([["claude", ["d"]]]);
    expect(sessionSections([done], sessionView(), { archived: false, now }).map((s) => s.key)).toEqual(["done"]);
  });

  test("by date, the days follow the sort", () => {
    const all = [
      session("today", SessionStatus.IDLE, { updated: -3600 }),
      session("yday", SessionStatus.IDLE, { updated: -86400 }),
      session("week", SessionStatus.IDLE, { updated: -4 * 86400 }),
      session("old", SessionStatus.IDLE, { updated: -30 * 86400 }),
      session("run", SessionStatus.RUNNING, { updated: -10 }),
    ];
    const secs = sessionSections(all, sessionView({ group: "date" }), { archived: false, now });
    expect(secs.map((s) => s.key)).toEqual(["today", "yesterday", "week", "earlier"]);
    expect(ids(secs[0].sessions)).toEqual(["run", "today"]);
    const oldest = sessionSections(all, sessionView({ group: "date", newestFirst: false }), { archived: false, now });
    expect(oldest.map((s) => s.key)).toEqual(["earlier", "week", "yesterday", "today"]);
  });

  test("by project and by coding agent, by name; by machine, in the order given", () => {
    const all = [
      session("a", SessionStatus.IDLE, { project: "web", agent: "gemini", machine: "m2", updated: -10 }),
      session("b", SessionStatus.IDLE, { project: "api", agent: "claude", machine: "m1", updated: -20 }),
      session("c", SessionStatus.IDLE, { project: "web", agent: "codex", machine: "m3", updated: -30 }),
    ];
    const projects = sessionSections(all, sessionView({ group: "project" }), { archived: false, now });
    expect(projects.map((s) => s.key)).toEqual(["api", "web"]);
    expect(ids(projects[1].sessions)).toEqual(["a", "c"]);
    expect(sessionSections(all, sessionView({ group: "agent" }), { archived: false, now }).map((s) => s.key)).toEqual(["claude", "codex", "gemini"]);
    expect(sessionSections(all, sessionView({ group: "machine" }), { archived: false, now, machines: ["m2", "m1"] }).map((s) => s.key)).toEqual(["m2", "m1", "m3"]);
  });

  test("pinned ones first, above the groups, by any grouping; an archived one with the archived", () => {
    const pin = (s: Session) => ((s.pinned = true), s);
    const all = [
      session("a", SessionStatus.IDLE, { project: "web", updated: -10 }),
      pin(session("p-old", SessionStatus.IDLE, { project: "api", updated: -900 })),
      pin(session("p-ask", SessionStatus.WAITING_INPUT, { project: "web", updated: -20 })),
      pin(session("p-gone", SessionStatus.ARCHIVED, { project: "web", updated: -5 })),
      session("b", SessionStatus.IDLE, { project: "api", updated: -30 }),
    ];
    for (const group of ["project", "status", "machine"] as const) {
      const secs = sessionSections(all, sessionView({ group }), { archived: true, now });
      expect(secs[0]).toEqual({ grouping: "pinned", key: "pinned", sessions: [all[2], all[1]] });
      expect(secs.slice(1).flatMap((x) => ids(x.sessions))).not.toContain("p-old");
      expect(secs.at(-1)).toMatchObject({ key: "archived", sessions: [all[3]] });
    }
    expect(sessionSections(all, sessionView({ group: "project" }), { archived: false, now }).map((x) => x.key)).toEqual(["pinned", "api", "web"]);
  });

  test("a failed turn needs the owner", () => {
    const s = session("f", SessionStatus.IDLE);
    progressOf(s).lastFailure = create(FailureSchema, { kind: FailureKind.CONTEXT_OVERFLOW });
    expect(isFailed(s) && needsAttention(s)).toBe(true);
    expect(statusOf(s)).toBe("attention");
  });

  test("an interrupted turn did not fail", () => {
    const s = session("i", SessionStatus.IDLE);
    progressOf(s).lastFailure = create(FailureSchema, { kind: FailureKind.INTERRUPTED, message: "interrupted by owner" });
    expect(isFailed(s) || needsAttention(s)).toBe(false);
    expect(statusOf(s)).toBe("done");
  });

  test("search matches text and ranks what needs the owner", () => {
    const all = [
      session("a", SessionStatus.IDLE, { updated: -10, title: "修复登录页" }),
      session("b", SessionStatus.CRASHED, { updated: -500, title: "登录重试" }),
      session("c", SessionStatus.ARCHIVED, { title: "登录归档" }),
      session("d", SessionStatus.RUNNING, { title: "别的" }),
    ];
    const text = (s: Session) => s.title;
    expect(ids(searchSessions(all, "登录", sessionFilter(), text))).toEqual(["b", "a"]);
    expect(ids(searchSessions(all, " 登录 ", sessionFilter({ archived: true }), text))).toEqual(["b", "a", "c"]);
    expect(ids(searchSessions(all, "", sessionFilter(), text))).toEqual(["b", "d", "a"]);
  });

  test("a session's question and turn", () => {
    const s = session("s", SessionStatus.WAITING_INPUT);
    ask(s);
    progressOf(s).turnCount = 2;
    expect(pendingQuestion(s)?.questionId).toBe("q1");
    expect(currentTurn(s)).toBe(3);
    // A question left over from a session no longer waiting is not pending.
    s.status = SessionStatus.IDLE;
    expect(pendingQuestion(s)).toBeUndefined();
    expect(currentTurn(s)).toBe(2);
  });

  test("unset timestamps", () => {
    const s = session("s", SessionStatus.IDLE);
    s.createdAt = undefined;
    expect(dateOf(undefined)).toBeUndefined();
    expect(createdDate(s)).toEqual(updatedDate(s));
    s.updatedAt = undefined;
    expect(dayOf(s, now)).toBe("earlier");
  });
});

describe("today's stats", () => {
  test("counts today's work", () => {
    const a = session("a", SessionStatus.IDLE, { updated: -600, created: -3 * 3600, agent: "claude" });
    progressOf(a).diffStat = create(DiffStatSchema, { filesChanged: 3, insertions: 86, deletions: 12 });
    progressOf(a).usage = create(UsageSchema, { inputTokens: 400_000n, outputTokens: 18_000n, costUsd: 1.42 });
    const b = session("b", SessionStatus.CRASHED, { updated: -60, created: -1800, agent: "codex" });
    progressOf(b).usage = create(UsageSchema, { costUsd: 0.5 });
    const c = session("c", SessionStatus.RUNNING, { created: -120, agent: "claude" });
    const old = session("old", SessionStatus.IDLE, { updated: -3 * 86400, agent: "codex" });
    const t = todayStats([a, b, c, old], now);
    expect([t.sessions, t.done, t.failed]).toEqual([3, 1, 1]);
    expect([t.files, t.insertions, t.deletions]).toEqual([3, 86, 12]);
    expect(t.tokens).toBe(418_000n);
    expect(t.cost).toBeCloseTo(1.92, 3);
    expect(t.hours.length).toBe(9);
    expect(t.hours.at(-1)!.hour).toBe(15);
    expect(t.hours.find((h) => h.hour === 12)?.count).toBe(1);
    expect(t.hours.find((h) => h.hour === 15)?.count).toBe(2);
    expect(t.byAgent).toEqual([
      { agent: "claude", count: 2 },
      { agent: "codex", count: 1 },
    ]);
  });

  test("hours before midnight are yesterday's and count nothing", () => {
    const early = new Date(2026, 9, 19, 2, 10);
    const lastNight = session("n", SessionStatus.RUNNING);
    lastNight.createdAt = timestampFromDate(new Date(2026, 9, 18, 23, 30));
    const thisMorning = session("t", SessionStatus.RUNNING);
    thisMorning.createdAt = timestampFromDate(new Date(2026, 9, 19, 1, 30));
    const t = todayStats([lastNight, thisMorning], early);
    expect(t.hours.map((h) => h.hour)).toEqual([18, 19, 20, 21, 22, 23, 0, 1, 2]);
    expect(t.hours.map((h) => h.count)).toEqual([0, 0, 0, 0, 0, 0, 0, 1, 0]);
  });
});

describe("pushed and paged sessions", () => {
  test("a change replaces an earlier state, a new session joins, a stale one is dropped", () => {
    const run = session("a", SessionStatus.RUNNING, { updated: -60 });
    progressOf(run).lastEventSeq = 5n;
    const idle = session("a", SessionStatus.IDLE, { updated: -10 });
    progressOf(idle).lastEventSeq = 7n;
    // A diff stat computed after the turn: no new event, a later updated_at.
    const stat = session("a", SessionStatus.IDLE, { updated: -5 });
    progressOf(stat).lastEventSeq = 7n;
    progressOf(stat).diffStat = create(DiffStatSchema, { filesChanged: 2 });
    const other = session("b", SessionStatus.IDLE);

    const list = mergeSessions([run], [idle, other]);
    expect(ids(list)).toEqual(["a", "b"]);
    expect(list[0].status).toBe(SessionStatus.IDLE);
    expect(mergeSessions(list, [stat])[0].progress?.diffStat?.filesChanged).toBe(2);
    // A page listed before the change answers after the watch told of it.
    expect(mergeSessions(list, [run])[0].status).toBe(SessionStatus.IDLE);
    // A deleted session leaves the list.
    expect(ids(mergeSessions(list, [], ["a"]))).toEqual(["b"]);
  });

  test("what the owner saw is kept from a state that compares earlier (工单 #285: a result stayed new however often opened)", () => {
    const at = (updated: number, turns: number, seen: number, seq: bigint) => {
      const s = session("a", SessionStatus.IDLE, { updated });
      progressOf(s).turnCount = turns;
      progressOf(s).lastEventSeq = seq;
      s.seen = create(SessionSeenSchema, { turns: seen });
      return s;
    };
    // Held as the machine showed it before it restarted; read back after it, its time is a moment earlier, and the
    // owner opening it then moves neither its events nor its time.
    const held = at(-1, 2, 1, 9n);
    const opened = at(-2, 2, 2, 9n);
    expect(statusOf(held)).toBe("unseen");
    const merged = mergeSessions([held], [opened])[0];
    expect(merged.seen?.turns).toBe(2);
    expect(statusOf(merged)).toBe("done");
    expect(merged.updatedAt).toEqual(held.updatedAt); // the rest stays as held
    // Opened again: no news.
    expect(openedNews(merged)).toBe("");
    // Seen of other turns says nothing of these: a page from before a new turn ended does not make it seen.
    const newer = at(0, 3, 2, 12n);
    expect(mergeSessions([newer], [opened])[0].seen?.turns).toBe(2);
    expect(statusOf(mergeSessions([newer], [at(-5, 2, 2, 9n)])[0])).toBe("unseen");
    // A later state that saw less (a page listed before the owner opened it, answered after): what was seen stays.
    const before = at(0, 2, 1, 9n);
    expect(mergeSessions([merged], [before])[0].seen?.turns).toBe(2);
  });

  test("relisting the first page goes on from the newer boundary", () => {
    const cursor = (seconds: number, id: string) =>
      create(SessionCursorSchema, { updatedAt: timestampFromDate(new Date(now.getTime() + seconds * 1000)), sessionId: id });
    const deep = cursor(-86400, "s1");
    const first = cursor(-60, "s9");
    expect(relistedCursor(deep, first)).toBe(first);
    expect(relistedCursor(first, deep)).toBe(first);
    expect(relistedCursor(undefined, first)).toBe(first);
    expect(relistedCursor(deep, undefined)).toBe(deep);
    expect(relistedCursor(undefined, undefined)).toBeUndefined();
    expect(relistedCursor(cursor(-60, "s1"), first)).toBe(first);
  });
});

describe("a session whose machine is lost", () => {
  test("stays with what it last was at: in progress if it ran or asked, done otherwise; never needing the owner", () => {
    const now = new Date("2026-11-19T12:00:00Z");
    const was = { r: session("r", SessionStatus.RUNNING, { updated: 3 }), q: session("q", SessionStatus.WAITING_INPUT, { updated: 2 }), d: session("d", SessionStatus.IDLE, { updated: 1 }) };
    const unknown = Object.values(was).map((s) => ({ ...s, status: SessionStatus.UNSPECIFIED }));
    const secs = sessionSections(unknown, sessionView(), { archived: false, now, lastKnown: (id) => was[id as keyof typeof was] });
    expect(secs.map((s) => [s.key, s.sessions.map((x) => x.sessionId)])).toEqual([["active", ["r", "q"]], ["done", ["d"]]]);
    expect(statusOf(unknown[0])).toBe("done"); // nothing known of what it was
  });
});
