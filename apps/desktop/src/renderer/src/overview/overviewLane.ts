import type { Session } from "@aide/proto/session";

export type OverviewLane = "working" | "doneUnread" | "idle";

// Wire enum values from aide.session.v1.SessionStatus so pure unit tests run in Node strip-only mode.
const STATUS_QUEUED = 1;
const STATUS_PREPARING = 2;
const STATUS_RUNNING = 3;
const STATUS_IDLE = 4;
const STATUS_WAITING_INPUT = 9;

/** Classifies a non-archived session into one of the three Overview status board lanes (#254). */
export function classifyOverviewLane(s: Pick<Session, "status" | "progress" | "seen">): OverviewLane {
  if (
    s.status === STATUS_QUEUED ||
    s.status === STATUS_PREPARING ||
    s.status === STATUS_RUNNING ||
    s.status === STATUS_WAITING_INPUT
  ) {
    return "working";
  }
  const turns = s.progress?.turnCount ?? 0;
  const seenTurns = s.seen?.turns ?? 0;
  if (s.status === STATUS_IDLE && turns > seenTurns && turns > 0) {
    return "doneUnread";
  }
  return "idle";
}
