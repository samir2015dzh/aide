// A long message of the owner's is folded to its first lines (工单 #292 条目 3), as plain functions so node --test
// loads this file as the other page logic. Lines as drawn count, a long line that wraps as several, not newlines.

/** The lines a folded message of the owner's shows. */
export const USER_FOLD_LINES = 6;

/**
 * The lines a message's text takes as drawn: its box's whole height (scrollHeight, the folded part too) less its
 * padding, in lines of its line height.
 */
export function drawnLines(scrollHeight: number, padding: number, lineHeight: number): number {
  if (lineHeight <= 0) return 0;
  return Math.round((scrollHeight - padding) / lineHeight);
}

/** Whether a message that takes that many lines is folded. */
export function folds(lines: number): boolean {
  return lines > USER_FOLD_LINES;
}
