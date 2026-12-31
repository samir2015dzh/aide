import { SessionStatus, type Session } from "@aide/proto/session";
import { t } from "./i18n";

// Work a session's agent left running in the background between turns (工单 #276): what the session waits on, and how
// it is said — its chip in the lists, its state under the page's title, the tip under it, and in the conversation the
// turn it began by itself when the work ended, or that the work stopped with its process.

/** What a session waits on in the background, as its agent described each; none while a turn runs. */
export function backgroundWaiting(s: Session): string[] {
  return s.status === SessionStatus.RUNNING ? [] : s.backgroundTasks;
}

/** The chip in a session's row: 「后台 · 1」. */
export function backgroundChip(n: number): string {
  return t("background.chip", { count: n });
}

/** The session page's state while it waits: 「空闲 · 后台等待 1 项」. */
export function backgroundState(n: number): string {
  return t("background.state", { count: n });
}

/** The tip's first line: what still runs, each as its agent described it. */
export function backgroundTip(tasks: readonly string[]): string {
  return t("background.tip", { tasks: tasks.join(t("background.and")) });
}

/** The tip's second line: what happens then. */
export function backgroundTipNote(): string {
  return t("background.tipNote");
}

/** The line over a turn nobody here asked for: the session began it as the work ended, or DSH ran it (by says so). */
export function wokenTitle(turn: number, by = ""): string {
  return t(by.startsWith("DSH Desktop") ? "background.wokenDSH" : "background.woken", { turn });
}

/** The card's title when the work stopped with its process. */
export function backgroundStoppedTitle(): string {
  return t("background.stopped");
}

/** The card's second line: what stopped, and why ("idle", "released", "exited"). */
export function backgroundStoppedLine(tasks: readonly string[], reason: string): string {
  const why = reason === "idle" || reason === "released" ? reason : "exited";
  return `${tasks.join(t("background.and"))} · ${t(`background.reason.${why}`)}`;
}
