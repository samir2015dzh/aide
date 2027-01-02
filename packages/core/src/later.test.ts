import { create } from "@bufbuild/protobuf";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { FailureKind, FailureSchema, SessionLaterSchema, SessionSeenSchema, SessionStatus, type Session } from "@aide/proto/session";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { i18n } from "./i18n";
import { interruptions } from "./interruptions";
import { laterChoices, laterTime } from "./later";
import { filterNotices, noticeDiff, noticeSnapshots, quietSessions } from "./notices";
import { isDoneUnseen, isDue, isPutOff, needsAttention, openedNews, sessionSections, sessionView, statusOf } from "./sessions";
import { nextPending, pendingQueue, putOffSessions, teamState } from "./team";
import { ask, at, now, progressOf, session } from "./testing";

/** s put off until a time from now, or due once it came. */
function off(s: Session, due = false, seconds = 3600): Session {
  s.later = create(SessionLaterSchema, { until: timestampFromDate(at(seconds)), due });
  return s;
}

const asking = (id: string) => {
  const s = session(id, SessionStatus.WAITING_INPUT, { by: "owner" });
  ask(s, `q-${id}`);
  return s;
};
const failed = (id: string) => {
  const s = session(id, SessionStatus.IDLE, { by: "owner" });
  progressOf(s).lastFailure = create(FailureSchema, { kind: FailureKind.QUOTA });
  return s;
};
const done = (id: string, turns = 1) => {
  const s = session(id, SessionStatus.IDLE, { by: "owner" });
  progressOf(s).turnCount = turns;
  s.seen = create(SessionSeenSchema, { turns: 0 });
  return s;
};
const ids = (list: Session[]) => list.map((s) => s.sessionId);
const none = { waiting: [], failed: [], due: [], finished: [] };

describe("put off (稍后再看)", () => {
  test("it needs the owner for nothing, and is in no list of theirs but its own", () => {
    const all = [off(asking("asks")), off(failed("failed"), false, 60), off(done("done"), false, 7200)];
    for (const s of all) {
      expect([isPutOff(s), isDue(s), needsAttention(s), isDoneUnseen(s), statusOf(s)], s.sessionId).toEqual([true, false, false, false, "done"]);
    }
    expect(teamState(all)).toMatchObject({ ...none, tag: { kind: "quiet" } });
    expect([pendingQueue(all), interruptions(all), nextPending(all)]).toEqual([[], [], undefined]);
    expect(ids(putOffSessions([...all, done("other"), off(session("gone", SessionStatus.ARCHIVED))]))).toEqual(["failed", "asks", "done"]);
    // At work, it still is.
    const runs = off(session("runs", SessionStatus.RUNNING));
    expect([ids(teamState([runs]).running), statusOf(runs)]).toEqual([["runs"], "active"]);
  });

  test("due, it needs the owner until they open it, whatever it was at", () => {
    const all = [off(asking("asks"), true), off(failed("failed"), true), off(done("done"), true), off(session("runs", SessionStatus.RUNNING), true)];
    for (const s of all) expect([isPutOff(s), isDue(s), needsAttention(s), statusOf(s)], s.sessionId).toEqual([false, true, true, "attention"]);
    const team = teamState(all);
    expect([ids(team.waiting), ids(team.failed), ids(team.due).sort(), ids(team.finished)]).toEqual([["asks"], [], ["done", "failed", "runs"], []]);
    expect(team.tag).toEqual({ kind: "needYou", count: 4 });
    expect(ids(pendingQueue(all))).toHaveLength(4);
    expect([interruptions(all), putOffSessions(all)]).toEqual([[], []]);
    expect(sessionSections(all, sessionView({ group: "status" }), { archived: false, now }).map((x) => x.key)).toEqual(["attention"]);
  });

  test("its page tells its machine once it is opened when due, also with nothing else new; one on a lost machine is not due", () => {
    const s = done("s");
    s.seen!.turns = 1;
    expect([openedNews(s), openedNews(off(s)), openedNews(off(s, true))]).toEqual(["", "", "1//due"]);
    s.status = SessionStatus.UNSPECIFIED;
    expect([isDue(s), needsAttention(s), openedNews(s)]).toEqual([false, false, ""]);
  });
});

describe("its notices", () => {
  beforeAll(() => void i18n.changeLanguage("zh-CN"));
  afterAll(() => void i18n.changeLanguage("zh-CN"));
  const grant = () => "her";

  test("a turn finishing, failing or going quiet while put off tells nothing; its time does, once", () => {
    const runs = off(session("s", SessionStatus.RUNNING, { by: "owner", title: "改登录页" }));
    progressOf(runs).turnStartedAt = timestampFromDate(at(-600));
    expect(quietSessions([runs], now, new Set())).toEqual([]);
    const before = noticeSnapshots([runs]);
    expect(noticeDiff(before, [off(done("s"))], grant)).toEqual([]);
    expect(noticeDiff(before, [off(failed("s"))], grant)).toEqual([]);

    const waits = noticeSnapshots([off(done("s"))]);
    const due = off(done("s", 2), true);
    due.title = "改登录页";
    const told = noticeDiff(waits, [due], grant);
    expect(told).toEqual([{ kind: "later", sessionId: "s", title: "稍后再看", body: "改登录页" }]);
    expect(filterNotices(told, { notifyStarted: false, notifyQuestion: false, notifyFailed: false, notifyTurnDone: false })).toEqual(told);
    expect(noticeDiff(noticeSnapshots([due]), [due], grant)).toEqual([]);
    // It was due before this app started; nothing of a question put off.
    expect(noticeDiff(new Map(), [due, off(asking("q"))], grant).map((i) => i.kind)).toEqual(["later"]);
  });
});

describe("its times", () => {
  beforeAll(() => void i18n.changeLanguage("zh-CN"));
  afterAll(() => void i18n.changeLanguage("zh-CN"));
  const offered = (d: Date) => laterChoices(d).map((c) => [c.id, c.at]);

  test("in an hour, this evening while it is to come, tomorrow morning, next Monday", () => {
    // now is a Monday: next Monday is a week away.
    expect(offered(now)).toEqual([
      ["hour", at(3600)],
      ["evening", new Date(2026, 9, 19, 20)],
      ["tomorrow", new Date(2026, 9, 20, 9)],
      ["monday", new Date(2026, 9, 26, 9)],
    ]);
    const evening = laterChoices(new Date(2026, 9, 31, 20)); // a Saturday at eight, the last of its month
    expect(evening.map((c) => c.id)).toEqual(["hour", "tomorrow", "monday"]);
    expect(evening.slice(1).map((c) => c.at)).toEqual([new Date(2026, 10, 1, 9), new Date(2026, 10, 2, 9)]);
  });

  test("when it comes back, said short", () => {
    const back = (d: Date) => laterTime(off(done("s"), false, (d.getTime() - now.getTime()) / 1000), now);
    expect([back(at(3600)), back(new Date(2026, 9, 20, 9)), back(new Date(2026, 9, 26, 9))]).toEqual(["16:42", "明天 09:00", "10月26日 09:00"]);
    expect([laterTime(off(done("s"), true), now), laterTime(done("s"), now)]).toEqual(["", ""]);
  });
});
