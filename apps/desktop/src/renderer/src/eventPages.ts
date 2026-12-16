// What a read-only session page (Claude Code's, DSH's, Antigravity's) holds of a transcript, read a page at a time
// (工单 #291 #15): an earlier page goes before what is held, what came since after it, each event once by its seq.

type Seqd = { seq: bigint };

/**
 * held with the page read before `before` put first: only when `before` is still the first held (a second click, or
 * an answer that comes after the transcript was read again, changes nothing), and only events older than it. held
 * itself when nothing changes.
 */
export function withEarlier<T extends Seqd>(held: T[], page: T[], before: bigint): T[] {
  if (held.length && held[0].seq !== before) return held;
  const first = held.length ? held[0].seq : before;
  const older = page.filter((e) => e.seq < first);
  return older.length ? [...older, ...held] : held;
}

/** held with what came after its last event put after it, each once; held itself when nothing new came. */
export function withLater<T extends Seqd>(held: T[], page: T[]): T[] {
  const last = held.at(-1)?.seq;
  const newer = last === undefined ? page : page.filter((e) => e.seq > last);
  return newer.length ? [...held, ...newer] : held;
}
