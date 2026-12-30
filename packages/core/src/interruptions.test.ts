import { create } from "@bufbuild/protobuf";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { FailureKind, FailureSchema, ResetSource, SessionStatus, TurnUnfinishedSchema, UnfinishedReason_Kind, type Session } from "@aide/proto/session";
import table from "../../../rust/crates/aide-session/testdata/interruptions.json" with { type: "json" };
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { i18n } from "./i18n";
import { continueMessageId, interruptionDetail, interruptionOf, interruptionResumes, interruptions, interruptionTitle } from "./interruptions";
import { needsAttention } from "./sessions";
import { pendingQueue, teamState } from "./team";
import { at, now, progressOf, session } from "./testing";

// The cases the Android app (InterruptionsTest.kt) and the machine's first page (aide-session/src/sessionlist.rs) are checked against too.
type Case = {
  name: string;
  session: {
    status: string;
    failure?: string;
    unfinished?: string[];
    unfinished_ago?: number;
    dismissed?: boolean;
    quota_resume_in?: number;
    created_by?: string;
    last_event_ago?: number;
    updated_ago?: number;
  };
  want: { why: string; ago: number; resumes: boolean; continues: boolean } | null;
};

function sessionOf(c: Case["session"]): Session {
  const s = session("s", SessionStatus[c.status as keyof typeof SessionStatus], { by: c.created_by ?? "owner", updated: -(c.updated_ago ?? 5) });
  const p = progressOf(s);
  if (c.last_event_ago !== undefined) p.lastEventAt = timestampFromDate(at(-c.last_event_ago));
  if (c.failure) p.lastFailure = create(FailureSchema, { kind: FailureKind[c.failure as keyof typeof FailureKind] });
  if (c.unfinished) {
    s.unfinished = create(TurnUnfinishedSchema, {
      at: c.unfinished_ago === undefined ? undefined : timestampFromDate(at(-c.unfinished_ago)),
      reasons: c.unfinished.map((k) => ({ kind: UnfinishedReason_Kind[k as keyof typeof UnfinishedReason_Kind], detail: "x" })),
    });
  }
  if (c.quota_resume_in !== undefined) s.quotaResumeAt = timestampFromDate(at(c.quota_resume_in));
  s.interruptionDismissed = c.dismissed ?? false;
  return s;
}

const failed = (id: string, kind: FailureKind, ago: number, status = SessionStatus.IDLE) => {
  const s = session(id, status, { by: "owner", updated: -ago });
  progressOf(s).lastFailure = create(FailureSchema, { kind, message: "raw: exit status 1" });
  return s;
};

describe("the shared cases", () => {
  for (const c of (table as { cases: Case[] }).cases) {
    test(c.name, () => {
      const i = interruptionOf(sessionOf(c.session));
      expect(i && { why: i.why, ago: (now.getTime() - i.at.getTime()) / 1000, resumes: i.resumesAt !== undefined, continues: i.continues }).toEqual(c.want ?? undefined);
    });
  }
});

describe("the list", () => {
  test("newest first; not one its rescue went on from", () => {
    const old = failed("old", FailureKind.QUOTA, 300);
    const taken = failed("taken", FailureKind.QUOTA, 200);
    const fresh = failed("fresh", FailureKind.INTERRUPTED, 100);
    const rescue = session("rescue", SessionStatus.IDLE);
    rescue.rescuedFromSessionId = "taken";
    expect(interruptions([old, taken, rescue, fresh]).map((i) => i.session.sessionId)).toEqual(["fresh", "old"]);
  });

  test("a failure put away waits on the owner no more, and is not a finished one", () => {
    const s = failed("s", FailureKind.QUOTA, 60);
    expect([needsAttention(s), pendingQueue([s]).length]).toEqual([true, 1]);
    s.interruptionDismissed = true;
    expect([needsAttention(s), pendingQueue([s]).length]).toEqual([false, 0]);
    expect(teamState([s])).toMatchObject({ failed: [], finished: [], tag: { kind: "quiet" } });
  });

  test("one message id for an interruption, another for the next", () => {
    const s = failed("s", FailureKind.QUOTA, 60);
    expect(continueMessageId(s)).toBe(`continue-s-${at(-60).getTime()}`); // an older machine
    progressOf(s).lastEventSeq = 12n;
    expect(continueMessageId(s)).toBe("continue-s-12");
  });
});

describe("its words", () => {
  beforeAll(() => void i18n.changeLanguage("zh-CN"));
  afterAll(() => void i18n.changeLanguage("zh-CN"));
  const words = (s: Session) => {
    const i = interruptionOf(s)!;
    return [interruptionTitle(i.why), interruptionDetail(i, now)];
  };

  test("the reason, then what there is to say of it; never the raw message", () => {
    expect(words(failed("s", FailureKind.INTERRUPTED, 1))).toEqual(["手动停止", ""]);
    expect(words(failed("s", FailureKind.AGENT_CRASHED, 1, SessionStatus.CRASHED))).toEqual(["进程退出", "Claude Code 意外退出了"]);
    expect(words(failed("s", FailureKind.NETWORK, 1))).toEqual(["网络断开", "Claude Code 无法连接网络"]);
    expect(words(failed("s", FailureKind.TIMEOUT, 1))).toEqual(["出错停下", "本轮执行已超时"]);
    expect(words(failed("s", 999 as FailureKind, 1))).toEqual(["原因未知", "没有记下是什么让它停下的，打开会话看看"]);
    expect(words(sessionOf({ status: "IDLE", unfinished: ["SAYS_UNFINISHED"] }))).toEqual(["没做完", "它自己说还没做完：x"]);
  });

  test("a quota says when it is back, unless the machine goes on by itself then", () => {
    const s = failed("s", FailureKind.QUOTA, 1);
    s.progress!.lastFailure!.resetsAt = timestampFromDate(new Date(2026, 9, 19, 18, 5));
    s.progress!.lastFailure!.resetSource = ResetSource.AGENT;
    expect(words(s)).toEqual(["额度用完", "Claude Code 的额度已用完 · 额度约 18:05 恢复"]);
    s.quotaResumeAt = s.progress!.lastFailure!.resetsAt;
    expect(words(s)).toEqual(["额度用完", "Claude Code 的额度已用完"]);
    expect(interruptionResumes(interruptionOf(s)!.resumesAt!, now)).toBe("等待自动续跑（18:05）");
  });

  test("in English too", () => {
    void i18n.changeLanguage("en");
    expect(words(failed("s", FailureKind.INTERRUPTED, 1))[0]).toBe("Stopped by hand");
    void i18n.changeLanguage("zh-CN");
  });
});
