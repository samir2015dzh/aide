// Where what is new since the person last read a session starts: the one line over it, as the session opens. Plain
// functions: node --test loads this file.

import type { Sequenced } from "./segments.ts";

/** What was read of a session, as its page opens. */
export type ReadBefore = {
  /** How many of its turns the person has seen, on any device (Session.seen); 0: it was never opened with a turn over. */
  turns: number;
  /** How many it has. */
  turnCount: number;
  /** The last event its page showed the person here, since the app started. */
  to?: bigint;
  /** Its last event: what comes after arrives while the person looks. */
  last: bigint;
};

// What each session's page last showed the person (Session.seen counts whole turns: it says nothing of a turn left half read).
const shown = new Map<string, bigint>();
export const readTo = (sessionId: string): bigint | undefined => shown.get(sessionId);
/** The person has the conversation in front of them, up to seq. */
export function noteRead(sessionId: string, seq: bigint) {
  if (seq > (shown.get(sessionId) ?? 0n)) shown.set(sessionId, seq);
}

/**
 * The seq what is new starts at: after the last turn seen, and after what its page showed here. "earlier": that is
 * before the events read so far (partial). Undefined: nothing is new, or nothing says what was read.
 */
export function newFrom(events: readonly Sequenced[], partial: boolean, was: ReadBefore): bigint | "earlier" | undefined {
  if (was.to === undefined ? was.turns === 0 || was.turnCount <= was.turns : was.to >= was.last) return undefined;
  const after = (was.to ?? 0n) + 1n;
  const turnOf = (e: Sequenced) => (e.kind.case === "turnStarted" ? ((e.kind.value as { turn?: number }).turn ?? 0) : undefined);
  const seen = events.findLastIndex((e) => (turnOf(e) ?? Infinity) <= was.turns);
  if (seen < 0) return partial && events[0]?.seq > after ? "earlier" : after;
  const next = events.slice(seen + 1).find((e) => turnOf(e) !== undefined);
  if (!next || next.seq > was.last) return undefined;
  return next.seq > after ? next.seq : after;
}

/** A row as far as the line goes: where it starts, and whether it is one's own message or a turn's time. */
export type LineRow = { key: string; seq: bigint; kind: string; own: boolean };

/** The row the line is over: the first new one that is not one's own message, with its turn's time line. */
export function lineOver(rows: readonly LineRow[], from: bigint, last: bigint): string | undefined {
  const i = rows.findIndex((r) => r.seq >= from && r.seq <= last && !r.own && r.kind !== "turn");
  if (i < 0) return undefined;
  const before = rows[i - 1];
  return (before?.kind === "turn" && before.seq >= from ? before : rows[i]).key;
}
