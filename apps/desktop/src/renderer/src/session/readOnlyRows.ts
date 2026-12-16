// The rows of a read-only conversation (ReadRows.tsx), as plain functions: no module is imported, so that node --test
// loads this file as the other page logic.
import type { TranscriptItem } from "@aide/core";
import type { VirtualRow } from "./useVirtualRows";

/** A row of a read-only conversation: its item, where it is (i), the turn before (a turn's), whether it ends a reply (an agent's). */
export type ReadRow = VirtualRow & { it: TranscriptItem; i: number; previous?: Date; end: boolean };

/**
 * The rows of a conversation's items, in one pass each way: a turn's line knows the turn before; an agent's message
 * ends its reply when a message, a turn or a turn's end comes after it before another of its messages, and the last
 * one when `lastEnds` (false while its turn still runs).
 */
export function readRows(items: readonly TranscriptItem[], lastEnds = true): ReadRow[] {
  const ends: boolean[] = new Array(items.length);
  let next: "agent" | "break" | undefined;
  for (let i = items.length - 1; i >= 0; i--) {
    ends[i] = next === "agent" ? false : next === "break" ? true : lastEnds;
    const k = items[i].kind;
    if (k === "agent") next = "agent";
    else if (k === "user" || k === "turn" || k === "turnEnd") next = "break";
  }
  const out: ReadRow[] = [];
  let turn: { at?: Date } | undefined;
  items.forEach((it, i) => {
    out.push({ key: String(it.seq), kind: it.kind, it, i, previous: it.kind === "turn" ? turn?.at : undefined, end: ends[i] });
    if (it.kind === "turn") turn = it;
  });
  return out;
}
