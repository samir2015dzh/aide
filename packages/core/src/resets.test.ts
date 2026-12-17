import { create } from "@bufbuild/protobuf";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { FailureKind, FailureSchema, ResetSource, SessionStatus, type Failure } from "@aide/proto/session";
import { describe, expect, test } from "vitest";
import { autoResumeLine, clockAt, estimateHint, resetLine } from "./resets";
import { progressOf, session } from "./testing";

// 工单 #293: when a failure can be tried again, and the automatic resume, in the words the session page says them.

const now = new Date(2026, 11, 17, 10, 0);
const at = (h: number, m = 0, day = 17) => new Date(2026, 11, day, h, m);
const failure = (kind: FailureKind, when: Date | undefined, resetSource = ResetSource.UNSPECIFIED): Failure =>
  create(FailureSchema, { kind, resetsAt: when && timestampFromDate(when), resetSource });

describe("resetLine", () => {
  test("an exact reset, today and another day", () => {
    expect(resetLine(failure(FailureKind.QUOTA, at(14, 5), ResetSource.AGENT), now)).toEqual({ text: "额度约 14:05 恢复", estimate: false });
    expect(resetLine(failure(FailureKind.QUOTA, at(9, 30, 20), ResetSource.USAGE_WINDOW), now)).toEqual({ text: "额度约 12月20日 09:30 恢复", estimate: false });
  });
  test("an estimate reads apart from an exact time", () => {
    expect(resetLine(failure(FailureKind.QUOTA, at(10, 15), ResetSource.ESTIMATE), now)).toEqual({ text: "额度预计 10:15 前后恢复（估算）", estimate: true });
    expect(estimateHint("Claude Code")).toBe("Claude Code 没说额度何时恢复，这是估算，以实际为准。");
  });
  test("a reset gone by", () => {
    expect(resetLine(failure(FailureKind.QUOTA, at(9), ResetSource.AGENT), now)?.text).toBe("额度应已在 09:00 恢复");
    expect(resetLine(failure(FailureKind.QUOTA, at(9), ResetSource.ESTIMATE), now)?.text).toBe("额度预计已在 09:00 前后恢复（估算）");
  });
  test("a rate limit, and the machine's own retry (工单 #293 #4)", () => {
    expect(resetLine(failure(FailureKind.RATE_LIMIT, at(10, 1), ResetSource.AGENT), now)?.text).toBe("约 10:01 可再试");
    expect(resetLine(failure(FailureKind.RATE_LIMIT, at(10, 2), ResetSource.RETRY), now)).toEqual({ text: "10:02 自动重试", estimate: false });
    expect(resetLine(failure(FailureKind.NETWORK, at(10, 2), ResetSource.RETRY), now)?.text).toBe("10:02 自动重试");
    // Retried already: nothing left to say.
    expect(resetLine(failure(FailureKind.RATE_LIMIT, at(9, 59), ResetSource.RETRY), now)).toBeUndefined();
  });
  test("nothing says when", () => {
    expect(resetLine(failure(FailureKind.QUOTA, undefined), now)).toBeUndefined();
    expect(resetLine(undefined, now)).toBeUndefined();
  });
});

describe("autoResumeLine", () => {
  const quota = (resume?: Date) => {
    const s = session("s", SessionStatus.IDLE);
    progressOf(s).lastFailure = failure(FailureKind.QUOTA, at(14), ResetSource.AGENT);
    if (resume) s.quotaResumeAt = timestampFromDate(resume);
    return s;
  };
  test("scheduled", () => {
    expect(autoResumeLine(quota(at(14, 0)), true, now)).toEqual({ text: "已安排自动续跑（14:00）", scheduled: true });
    expect(autoResumeLine(quota(at(8, 0, 18)), undefined, now)?.text).toBe("已安排自动续跑（12月18日 08:00）");
  });
  test("off, on with nothing scheduled, not known", () => {
    expect(autoResumeLine(quota(), false, now)).toEqual({ text: "未开启自动续跑", scheduled: false });
    expect(autoResumeLine(quota(), true, now)).toBeUndefined();
    expect(autoResumeLine(quota(), undefined, now)).toBeUndefined();
  });
  test("not a quota failure", () => {
    const s = quota();
    progressOf(s).lastFailure = failure(FailureKind.RATE_LIMIT, at(14), ResetSource.AGENT);
    expect(autoResumeLine(s, false, now)).toBeUndefined();
  });
  test("a time on another day has its date", () => {
    expect(clockAt(at(23, 59), now)).toBe("23:59");
    expect(clockAt(at(0, 1, 18), now)).toBe("12月18日 00:01");
  });
});
