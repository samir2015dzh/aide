import type { Session } from "@aide/proto/session";
import { hourMinute, isTomorrow } from "./calendar";
import { t } from "./i18n";
import { clockAt } from "./resets";
import { dateOf, isPutOff } from "./sessions";

// 稍后再看: the times the owner can put a session off to, and when one comes back, in words (Session.later). The machine
// keeps the time and says when it came; nothing here counts down.

export type LaterChoice = { id: "hour" | "evening" | "tomorrow" | "monday"; at: Date };

/** The times offered at now, on the owner's own clock: this evening only while it is still to come. */
export function laterChoices(now: Date): LaterChoice[] {
  const on = (days: number, hour: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() + days, hour);
  const evening = on(0, 20);
  return [
    { id: "hour", at: new Date(now.getTime() + 3600_000) },
    ...(now < evening ? [{ id: "evening" as const, at: evening }] : []),
    { id: "tomorrow", at: on(1, 9) },
    { id: "monday", at: on((8 - now.getDay()) % 7 || 7, 9) },
  ];
}

/** When a session put off comes back: 「20:00」, 「明天 09:00」, else with its date; "" for one not put off. */
export function laterTime(s: Session, now: Date): string {
  const at = isPutOff(s) ? dateOf(s.later?.until) : undefined;
  if (!at) return "";
  return isTomorrow(at, now) ? t("later.tomorrow", { time: hourMinute(at) }) : clockAt(at, now);
}
