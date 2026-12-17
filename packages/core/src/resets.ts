import { FailureKind, ResetSource, type Failure, type Session } from "@aide/proto/session";
import { hourMinute, monthDay, sameDay } from "./calendar";
import { t } from "./i18n";
import { dateOf } from "./sessions";

// 工单 #293: when a failure can be tried again, and when the machine goes on by itself, as the session page says it
// where it tells the failure. An estimate never reads as an exact time.

/** A time to come, or just gone: "14:05" today, else with its date ("Dec 18 14:05"). */
export function clockAt(d: Date, now: Date): string {
  return sameDay(d, now) ? hourMinute(d) : `${monthDay(d)} ${hourMinute(d)}`;
}

/** A line of the failure's times: its words, and whether it is an estimate (shown apart, with estimateHint). */
export type ResetLine = { text: string; estimate: boolean };

/**
 * When the failure can be tried again (Failure.resets_at): a quota's reset, a rate limit's end as the agent said it,
 * or the machine's own retry. undefined when nothing says when.
 */
export function resetLine(f: Failure | undefined, now: Date): ResetLine | undefined {
  const at = dateOf(f?.resetsAt);
  if (!f || !at) return undefined;
  const time = clockAt(at, now);
  const past = at.getTime() <= now.getTime();
  if (f.resetSource === ResetSource.RETRY) return past ? undefined : { text: t("resets.retry", { time }), estimate: false };
  const estimate = f.resetSource === ResetSource.ESTIMATE;
  if (f.kind === FailureKind.QUOTA) {
    const key = estimate ? (past ? "resets.quotaEstimatePast" : "resets.quotaEstimate") : past ? "resets.quotaPast" : "resets.quota";
    return { text: t(key, { time }), estimate };
  }
  if (f.kind === FailureKind.RATE_LIMIT && !past && !estimate) return { text: t("resets.rateLimit", { time }), estimate };
  return undefined;
}

/** What an estimate is, said beside it (agent: the coding agent's title). */
export function estimateHint(agent: string): string {
  return t("resets.estimateHint", { agent });
}

/**
 * The automatic resume after the quota resets, for a session whose last failure is its quota: scheduled (and when),
 * or off by its agent's policy (autoResume: the machine's AgentStatus.quota_recovery.auto_resume_on_reset; undefined
 * when not known). undefined when neither is so: another failure, or on but nothing scheduled (it ran, or another way
 * of recovery was taken).
 */
export function autoResumeLine(s: Session, autoResume: boolean | undefined, now: Date): { text: string; scheduled: boolean } | undefined {
  if (s.progress?.lastFailure?.kind !== FailureKind.QUOTA) return undefined;
  const at = dateOf(s.quotaResumeAt);
  if (at) return { text: t("resets.resumeScheduled", { time: clockAt(at, now) }), scheduled: true };
  if (autoResume === false) return { text: t("resets.resumeOff"), scheduled: false };
  return undefined;
}
