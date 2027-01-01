import { FailureKind, SessionState, type Session } from "@aide/proto/session";
import { codingAgentTitle } from "./agents";
import { t } from "./i18n";
import { clockAt, resetLine } from "./resets";
import { dateOf, updatedDate } from "./sessions";
import { lastEventAt, stateOf } from "./states";
import { failureHeadline, isToldApart } from "./text";
import { unfinishedLine, unfinishedShown } from "./unfinished";

// 「未完成」 (工单 #306): the sessions whose last turn broke off, in one list, whatever broke it. No new state: it is
// what the session already says, its last turn failed or was stopped (stateOf), or ended with its work not done
// (unfinishedShown, 工单 #277). The machine keeps only that the owner put one away (Session.interruption_dismissed,
// over with its next turn). Worked out from the sessions as last known, so one whose machine went offline stays listed.
// The Android app's Interruptions.kt is its twin; both are checked against the same interruptions.json.

/** What broke it off, as the owner reads it; "unknown" when nothing says (never guessed). */
export type InterruptionWhy = "stopped" | "exited" | "quota" | "network" | "unfinished" | "failed" | "unknown";

export type Interruption = {
  session: Session;
  why: InterruptionWhy;
  /** When it broke off. */
  at: Date;
  /** The machine goes on with it by itself then (工单 #293): not to be continued by hand, or it would run twice. */
  resumesAt?: Date;
  /** The owner can continue it: their own session (an agent's only takes its agent's messages), not resuming by itself. */
  continues: boolean;
};

/**
 * What s's last turn left broken off; undefined when it did not, or the owner put it away, or off (稍后再看: it has its
 * own list, and then 需要你处理 once due).
 */
export function interruptionOf(s: Session): Interruption | undefined {
  if (s.interruptionDismissed || s.later) return undefined;
  const state = stateOf(s);
  const broke = state === SessionState.FAILED || state === SessionState.INTERRUPTED;
  const ended = state === SessionState.DONE || state === SessionState.DONE_UNSEEN;
  if (!broke && !(ended && unfinishedShown(s).length > 0)) return undefined;
  const resumesAt = broke ? dateOf(s.quotaResumeAt) : undefined;
  return {
    session: s,
    why: broke ? whyOf(s.progress?.lastFailure?.kind) : "unfinished",
    at: (broke ? undefined : dateOf(s.unfinished?.at)) ?? lastEventAt(s) ?? updatedDate(s),
    resumesAt,
    continues: s.createdBy === "owner" && !resumesAt,
  };
}

function whyOf(kind: FailureKind | undefined): InterruptionWhy {
  switch (kind) {
    case FailureKind.INTERRUPTED:
      return "stopped";
    case FailureKind.AGENT_CRASHED:
    case FailureKind.MEMORY_LIMIT:
      return "exited";
    case FailureKind.QUOTA:
      return "quota";
    case FailureKind.NETWORK:
      return "network";
  }
  return kind !== undefined && isToldApart(kind) ? "failed" : "unknown";
}

/** All of them, the newest first; not one another session took over (工单 #125: its rescue goes on with the work). */
export function interruptions(sessions: Session[]): Interruption[] {
  const rescued = new Set(sessions.map((s) => s.rescuedFromSessionId).filter((id) => id !== ""));
  return sessions
    .filter((s) => !rescued.has(s.sessionId))
    .map(interruptionOf)
    .filter((i) => i !== undefined)
    .sort((a, b) => b.at.getTime() - a.at.getTime() || (a.session.sessionId < b.session.sessionId ? 1 : -1));
}

/** Its reason in a word or two: 「手动停止」「进程退出」「额度用完」…. */
export function interruptionTitle(why: InterruptionWhy): string {
  return t(`interruption.${why}`);
}

/** What there is to say beyond the reason, in a line (never the agent's raw message); "" when nothing. */
export function interruptionDetail(i: Interruption, now: Date): string {
  const f = i.session.progress?.lastFailure;
  switch (i.why) {
    case "stopped":
      return "";
    case "unknown":
      return t("interruption.unknownDetail");
    case "unfinished":
      return unfinishedShown(i.session).map(unfinishedLine).join(" · ");
  }
  if (!f) return "";
  const reset = i.resumesAt ? undefined : resetLine(f, now); // the automatic resume says when already
  return [failureHeadline(f.kind, codingAgentTitle(i.session.agent), f.provider), reset?.text].filter(Boolean).join(" · ");
}

/** 「等待自动续跑（14:05）」. */
export function interruptionResumes(at: Date, now: Date): string {
  return t("interruption.resumes", { time: clockAt(at, now) });
}

/**
 * The id of the message that continues it: one for each interruption, so a second click, or another device, sends
 * nothing twice (SendMessageRequest.client_message_id).
 */
export function continueMessageId(s: Session): string {
  return `continue-${s.sessionId}-${s.progress?.lastEventSeq || updatedDate(s).getTime()}`;
}
