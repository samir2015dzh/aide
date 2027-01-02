import type { Step } from "@aide/core";

// The conversation's turns as the rail at its right shows them (TurnRail.tsx): one mark for each of the person's
// messages. Plain functions: node --test loads this file. After Alma's timeline (MIT).

/** One of the person's messages and what came of it, up to the next one. */
export type RailTurn = {
  /** Its row's key. */
  key: string;
  text: string;
  at: Date | undefined;
  /** The agent's last words in it, as Markdown; "" when there are none (yet). */
  reply: string;
  /** How long it went, in ms, once it is over and its start is known. */
  took?: number;
  insertions: number;
  deletions: number;
  /** How long its mark is, 0 to 1, by how much there is in it: a long stretch of work is found at a glance. */
  size: number;
};

/** How many steps make the longest mark. */
const FULL = 40;

export function railTurns(items: readonly Step[], isOwn: (it: Step) => boolean): RailTurn[] {
  const out: RailTurn[] = [];
  let steps = 0;
  const close = () => {
    const t = out.at(-1);
    if (t) t.size = Math.min(1, Math.log2(1 + steps) / Math.log2(1 + FULL));
    steps = 0;
  };
  for (const it of items) {
    const t = out.at(-1);
    if (it.kind === "user" && isOwn(it)) {
      close();
      out.push({ key: String(it.seq), text: it.text, at: it.at, reply: "", insertions: 0, deletions: 0, size: 0 });
    } else if (t && it.kind === "agent") t.reply = it.text || t.reply;
    else if (t && it.kind === "turnEnd") {
      t.took = it.took;
      t.insertions = it.end.diffStat?.insertions ?? 0;
      t.deletions = it.end.diffStat?.deletions ?? 0;
    }
    steps += it.kind === "tools" ? it.calls.length : 1;
  }
  close();
  return out;
}

/** The turn being read: the last whose message is at the top of the view or above it; at the end, the last. */
export function turnAt(mine: readonly number[], at: { row: number; end: boolean }): number {
  return at.end ? mine.length - 1 : Math.max(0, mine.findLastIndex((m) => m <= at.row));
}
