import type { Session } from "@aide/proto/session";

// 工单 #242: 全部标为已读 and 归档全部已完成, on the list of every session
// (the task feed had them too until it went, 工单 #270). What each takes is
// worked out here, apart from the screen, so it can be checked: what finished
// well and nothing else — never a turn at work, a question waiting for an
// answer or a failure to look at.
//
// Plain numbers for the enums: this file is tested under node --test, which
// takes no TypeScript enums (session.proto's values).
const STATUS_IDLE = 4;
const FAILURE_INTERRUPTED = 17;

/** Finished well, its result not opened yet, nor put off (稍后再看): what 全部标为已读 takes. */
export function readable(s: Session): boolean {
  return (
    (s.status as number) === STATUS_IDLE &&
    s.progress?.lastFailure === undefined &&
    s.progress?.pendingQuestion === undefined &&
    s.later === undefined &&
    s.seen !== undefined &&
    (s.progress?.turnCount ?? 0) > s.seen.turns
  );
}

/**
 * Finished (well, or stopped on purpose), nothing waiting on it: what 归档全部已完成 takes. Not one 「未完成」 lists
 * (unfinished: their ids, 工单 #306, 所有者 2026-12-22), until the owner puts it away there; nor one the owner means to
 * come back to (稍后再看).
 */
export function finished(s: Session, unfinished: ReadonlySet<string>): boolean {
  const f = s.progress?.lastFailure;
  return (
    (s.status as number) === STATUS_IDLE &&
    s.progress?.pendingQuestion === undefined &&
    s.later === undefined &&
    (f === undefined || (f.kind as number) === FAILURE_INTERRUPTED) &&
    !unfinished.has(s.sessionId)
  );
}

/** What 归档该项目全部已完成 takes (工单 #292 条目 5): what finished, as 归档全部已完成 takes it, of the project's sessions alone. */
export function finishedOf(sessions: readonly Session[], project: string, unfinished: ReadonlySet<string>): Session[] {
  return sessions.filter((s) => s.projectId === project && finished(s, unfinished));
}

/** Still not read, as a machine answered (an older one takes no read: it is opened then). */
export function stillUnread(s: Session | undefined): boolean {
  return s !== undefined && s.seen !== undefined && (s.progress?.turnCount ?? 0) > s.seen.turns;
}

/**
 * Runs each, a few at a time; how many went, which didn't (bad) and the first reason one didn't. step hears how many
 * are through so far, gone or not (工单 #291 #38).
 */
export async function eachOf<T>(items: readonly T[], run: (item: T) => Promise<unknown>, width = 6, step?: (through: number) => void): Promise<{ ok: T[]; failed: number; bad: T[]; why?: unknown }> {
  const ok: T[] = [];
  const bad: T[] = [];
  let failed = 0;
  let why: unknown;
  let next = 0;
  const worker = async () => {
    while (next < items.length) {
      const item = items[next++];
      try {
        await run(item);
        ok.push(item);
      } catch (e) {
        failed++;
        bad.push(item);
        why ??= e;
      }
      step?.(ok.length + bad.length);
    }
  };
  await Promise.all(Array.from({ length: Math.min(width, items.length) }, worker));
  return { ok, failed, bad, why };
}

/** The first few of what didn't go, for the line that names them, and how many more (工单 #291 #38). */
export function someNames(names: readonly string[], most = 3): { first: string[]; more: number } {
  return { first: names.slice(0, most), more: Math.max(0, names.length - most) };
}
