import { clone, create } from "@bufbuild/protobuf";
import { MachineSchema } from "@aide/proto/local";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { DiffStatSchema, FailureKind, FailureSchema, SessionSchema, SessionSeenSchema, SessionStatus } from "@aide/proto/session";
import { describe, expect, test } from "vitest";
import { filterNotices, noticeDiff, noticeSnapshot, noticeSnapshots, questionAcks, quietSessions, roomNotices, roomSnapshots, silentBurnNotices, silentBurnsOf, silentBurnText, type NoticeItem } from "./notices";
import { RoomSchema } from "@aide/proto/machine";
import { i18n } from "./i18n";
import { ask, at, progressOf, session } from "./testing";

const grant = () => "Grok Bot";

describe("session notices", () => {
  test("a new question is noticed once", () => {
    const s = session("s", SessionStatus.WAITING_INPUT, { title: "修复登录" });
    ask(s);
    const items = noticeDiff(new Map(), [s], grant);
    expect(items).toEqual([{ kind: "question", sessionId: "s", title: "Grok Bot 在等你回答", body: "修复登录：跳到哪里？" }]);
    expect(noticeDiff(new Map([["s", noticeSnapshot(s)]]), [s], grant)).toEqual([]);
  });

  test("a session created since the first look is new", () => {
    // Created a minute ago (testing.session), and running already.
    const s = session("s", SessionStatus.RUNNING, { title: "修复登录", updated: 0 });
    expect(noticeDiff(new Map(), [s], grant, at(-61))).toEqual([
      { kind: "started", sessionId: "s", title: "修复登录", body: "Grok Bot 发起 · app · Claude Code" },
    ]);
    // Created in the very second of the first look, after it: its time is kept to the second, the look's is not.
    const second = Math.floor(at(-60).getTime() / 1000) * 1000;
    s.createdAt = timestampFromDate(new Date(second));
    expect(noticeDiff(new Map(), [s], grant, new Date(second + 700)).map((i) => i.kind)).toEqual(["started"]);
    expect(noticeDiff(new Map(), [s], grant, new Date(second + 1000))).toEqual([]);
    // Seen before: no news again.
    expect(noticeDiff(noticeSnapshots([s]), [s], grant, at(-61))).toEqual([]);
    // Before the first look (since unset), or created before it: from
    // before, or a machine coming back.
    expect(noticeDiff(new Map(), [s], grant)).toEqual([]);
    expect(noticeDiff(new Map(), [s], grant, at(-59))).toEqual([]);
    // One that asks at once tells both.
    s.status = SessionStatus.WAITING_INPUT;
    ask(s);
    expect(noticeDiff(new Map(), [s], grant, at(-61)).map((i) => i.kind)).toEqual(["started", "question"]);
    // One the owner started: only its question, which its coding agent asks.
    s.createdBy = "owner";
    expect(noticeDiff(new Map(), [s], grant, at(-61)).map((i) => [i.kind, i.title])).toEqual([["question", "Claude Code 在等你回答"]]);
  });

  test("a failure and a finished turn", () => {
    const running = session("s", SessionStatus.RUNNING);
    const crashed = clone(SessionSchema, running);
    crashed.status = SessionStatus.CRASHED;
    progressOf(crashed).lastFailure = create(FailureSchema, { kind: FailureKind.CONTEXT_OVERFLOW });
    const f = noticeDiff(new Map([["s", noticeSnapshot(running)]]), [crashed], grant);
    expect(f.map((i) => i.kind)).toEqual(["failed"]);
    expect(f[0].title).toContain("上下文已满");
    // Already failed before: nothing new.
    expect(noticeDiff(new Map([["s", noticeSnapshot(crashed)]]), [crashed], grant)).toEqual([]);
    // Failures of sessions seen for the first time are not news.
    expect(noticeDiff(new Map(), [crashed], grant)).toEqual([]);

    const done = clone(SessionSchema, running);
    done.status = SessionStatus.IDLE;
    progressOf(done).turnCount = 1;
    progressOf(done).diffStat = create(DiffStatSchema, { filesChanged: 2, insertions: 5 });
    const d = noticeDiff(new Map([["s", noticeSnapshot(running)]]), [done], grant);
    expect(d).toEqual([{ kind: "turnDone", sessionId: "s", title: "「s」：Agent 回复了", body: "2 个文件 +5 −0" }]);
  });

  test("a crash without a failure, and a turn without changes", () => {
    const running = session("s", SessionStatus.RUNNING);
    const crashed = clone(SessionSchema, running);
    crashed.status = SessionStatus.CRASHED;
    const f = noticeDiff(noticeSnapshots([running]), [crashed], grant);
    expect(f).toEqual([
      { kind: "failed", sessionId: "s", title: "「s」出错了：失败", body: "Grok Bot · Claude Code · app。" },
    ]);

    const done = clone(SessionSchema, running);
    done.status = SessionStatus.IDLE;
    progressOf(done).turnCount = 1;
    expect(noticeDiff(noticeSnapshots([running]), [done], grant).map((i) => i.body)).toEqual(["没有改动文件"]);
  });

  test("a turn the owner interrupted is no news", () => {
    const running = session("s", SessionStatus.RUNNING);
    const stopped = clone(SessionSchema, running);
    stopped.status = SessionStatus.IDLE;
    progressOf(stopped).turnCount = 1;
    progressOf(stopped).lastFailure = create(FailureSchema, { kind: FailureKind.INTERRUPTED, message: "interrupted by owner" });
    expect(noticeDiff(noticeSnapshots([running]), [stopped], grant)).toEqual([]);
  });

  test("the owner's preferences", () => {
    const items: NoticeItem[] = (["started", "question", "failed", "turnDone"] as const).map((kind) => ({
      kind,
      sessionId: "s",
      title: "",
      body: "",
    }));
    const kinds = (list: NoticeItem[]) => list.map((i) => i.kind);
    // Finished turns are off until switched on.
    expect(kinds(filterNotices(items, {}))).toEqual(["started", "question", "failed"]);
    expect(kinds(filterNotices(items, { notifyStarted: false, notifyQuestion: false, notifyTurnDone: true }))).toEqual(["failed", "turnDone"]);
    expect(kinds(filterNotices(items, { notifyFailed: false }))).toEqual(["started", "question"]);
  });
});

describe("questions a desktop told of", () => {
  test("each machine hears once that the desktop told the owner, and again once the owner is there", () => {
    const q = session("s1", SessionStatus.WAITING_INPUT);
    ask(q, "q1");
    q.seen = create(SessionSeenSchema, {});
    const older = session("s2", SessionStatus.WAITING_INPUT); // its machine keeps nothing seen
    ask(older, "q2");
    const quiet = session("s3", SessionStatus.WAITING_INPUT); // not told of (notices off)
    ask(quiet, "q3");
    quiet.seen = create(SessionSeenSchema, {});
    const told = new Set(["q1", "q2"]);
    expect(questionAcks([q, older, quiet], told, false)).toEqual([{ sessionId: "s1", questionId: "q1", present: false }]);
    q.seen = create(SessionSeenSchema, { questionId: "q1" });
    expect(questionAcks([q], told, false)).toEqual([]);
    expect(questionAcks([q], told, true)).toEqual([{ sessionId: "s1", questionId: "q1", present: true }]);
    q.seen = create(SessionSeenSchema, { questionId: "q1", questionPresent: true });
    expect(questionAcks([q], told, true)).toEqual([]);
    // Answered: nothing to tell.
    expect(questionAcks([{ ...q, status: SessionStatus.RUNNING }], told, true)).toEqual([]);
  });
});

describe("rooms and quiet bots (工单 #69, #70)", () => {
  const room = (id: string, over: object = {}) => create(RoomSchema, { roomId: id, name: id, hostMachineId: "m1", ...over } as never);
  test("a room tells once: its host's word anew, else more unread; not at the first look, not while open", () => {
    const before = roomSnapshots([room("a", { unread: 1 }), room("b"), room("c")]);
    const now = [
      room("a", { unread: 2, lastLine: "Muse：好了" }),
      room("b", { notice: "Muse 交出了共识结果", noticeAt: { seconds: 100n }, unread: 1 }),
      room("c", { unread: 3 }),
    ];
    expect(roomNotices(before, now, "c").map((n) => [n.roomId, n.body])).toEqual([["a", "Muse：好了"], ["b", "Muse 交出了共识结果"]]);
    expect(roomNotices(undefined, now, "")).toEqual([]);
    expect(roomNotices(roomSnapshots(now), now, "")).toEqual([]);
  });

  test("a turn quiet two minutes since it started: told once; not once the agent stirred", () => {
    const at = (s: number) => timestampFromDate(new Date(Date.UTC(2026, 10, 22, 10, 0, s)));
    const now = new Date(Date.UTC(2026, 10, 22, 10, 2, 30));
    const quiet = create(SessionSchema, { sessionId: "q", status: SessionStatus.RUNNING, progress: { turnStartedAt: at(0) } });
    const stirred = create(SessionSchema, { sessionId: "s", status: SessionStatus.RUNNING, progress: { turnStartedAt: at(0), lastEventAt: at(20) } });
    const young = create(SessionSchema, { sessionId: "y", status: SessionStatus.QUEUED, progress: { turnStartedAt: at(100) } });
    const idle = create(SessionSchema, { sessionId: "i", status: SessionStatus.IDLE, progress: { turnStartedAt: at(0) } });
    const got = quietSessions([quiet, stirred, young, idle], now, new Set());
    expect(got.map((x) => x.session.sessionId)).toEqual(["q"]);
    expect(quietSessions([quiet], now, new Set([got[0].key]))).toEqual([]);
  });

  test("silent burn alerts surface across machines once per unattended episode (#215)", () => {
    const m = create(MachineSchema, {
      machineId: "m1",
      machineName: "DevBox",
      status: {
        silentBurns: [
          {
            sessionId: "s_burn",
            title: "Refactor parser",
            agent: "antigravity",
            kind: "unattended_session",
            unattendedSince: { seconds: 1700000000n, nanos: 0 },
            burnedInputTokens: 120_000n,
            burnedOutputTokens: 5_000n,
            burnedTurns: 6,
            costUsd: 0.42,
          },
        ],
      },
    });
    const entries = silentBurnsOf([m]);
    expect(entries).toHaveLength(1);
    expect(entries[0].alert.sessionId).toBe("s_burn");
    const first = silentBurnNotices([m], new Set());
    expect(first).toHaveLength(1);
    expect(first[0].title).toContain("Antigravity");
    expect(first[0].body).toContain("Refactor parser");
    expect(silentBurnNotices([m], new Set([first[0].key]))).toEqual([]);
  });

  test("a silent burn says what uses quota, its evidence, and the finished turns' use apart (#243)", async () => {
    await i18n.changeLanguage("zh-CN");
    try {
      const now = new Date("2026-12-05T12:00:00Z");
      const bg = create(MachineSchema, {
        machineId: "m1",
        status: {
          silentBurns: [
            {
              sessionId: "s_bg",
              title: "润色",
              agent: "antigravity",
              kind: "background_activity",
              lastActivityAt: { seconds: BigInt(Math.trunc(now.getTime() / 1000) - 180), nanos: 0 },
              wakes: 2,
              burnedInputTokens: 2_000n,
              turnInputTokens: 60_000n,
              turnOutputTokens: 9_000n,
              turnCostUsd: 0.21,
              agentProcess: true,
              detail: "agent went on by itself between turns 2 time(s)",
            },
          ],
        },
      });
      const said = silentBurnText(silentBurnsOf([bg])[0].alert, now);
      expect(said.what).toContain("2 次");
      expect(said.evidence).toContain("最近一次活动 3 分钟前");
      expect(said.evidence).toContain("回合外增量 2K token");
      expect(said.turnUse).toContain("已完成回合用量 69K token");
      expect(said.turnUse).toContain("不是后台消耗");
      expect(said.process).not.toBe("");
      expect(`${said.what}${said.evidence}`).not.toContain("consuming quota");
      const body = silentBurnNotices([bg], new Set())[0].body;
      expect(body).toContain("「润色」");
      expect(body).not.toContain("69K");
    } finally {
      await i18n.changeLanguage("en");
    }
  });
});
