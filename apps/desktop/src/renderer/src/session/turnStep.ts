// Going from one message of the person's to the next in the open conversation (⌥⌘↑ / ⌥⌘↓). Plain functions: node --test
// loads this file. After Alma's turn jumps (MIT).

import type { Place } from "./Find";

/**
 * The row to go to, of those (in order) that hold the person's messages: up (-1), the start of the one being read, or
 * the one before; from the end, the last. Down (1), the next; "end" past the last one. Undefined: there is none that way.
 */
export function stepTarget(mine: readonly number[], at: Place, d: 1 | -1): number | "end" | undefined {
  if (d === 1) return at.end ? undefined : (mine.find((m) => m > at.row) ?? "end");
  return at.end ? mine.at(-1) : mine.findLast((m) => m < at.row || (m === at.row && at.past));
}
