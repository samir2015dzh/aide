// Following a conversation's end, and the way back to it (工单 #241): what counts as a new message while the
// person reads above the end, and how the count reads. Pure, for the session page and every other conversation.

/** A row of a conversation: its key (the same while it is written and after) and its kind. */
export type FollowRow = { readonly key: string; readonly kind: string };

/** The kinds that are something said: a new one of these, below where the person left the end, is a new message. */
export const MESSAGE_KINDS: ReadonlySet<string> = new Set(["user", "agent", "message", "question"]);

/** Whether a row is a message by its kind (tool steps, time lines and notes are not). */
export const isMessage = (r: FollowRow): boolean => MESSAGE_KINDS.has(r.kind);

/** How far from the end (px) still counts as at it: rows settling their heights move the end by a little. */
export const AT_END = 80;
/** How far from the end (px) the way back shows: a little way up, it is in reach without it. */
export const AWAY = 240;

/**
 * The messages that came in since the person left the end, the rows then being `seen` (their keys): those after the
 * last row they saw. Earlier history coming in goes above what they saw and does not count; a message written as it
 * comes keeps its key, so it counts once however long it grows. None of what they saw left (another conversation): 0.
 */
export function unreadAfter<R extends FollowRow>(rows: readonly R[], seen: ReadonlySet<string>, counted: (r: R) => boolean = isMessage): number {
  let last = -1;
  for (let i = rows.length - 1; i >= 0; i--) {
    if (seen.has(rows[i].key)) {
      last = i;
      break;
    }
  }
  if (last < 0) return 0;
  let n = 0;
  for (let i = last + 1; i < rows.length; i++) if (counted(rows[i])) n++;
  return n;
}

/** The count as the button shows it: up to 99, then 99+. */
export function unreadBadge(n: number): string {
  return n > 99 ? "99+" : String(Math.max(0, n));
}

/**
 * Where to start a glide to the end from: far away (more than three screens), first straight to two screens above
 * it, so the glide is short and the rows on the way need not all be drawn; near, from where it is.
 */
export function glideStart(top: number, height: number, view: number): number {
  const end = Math.max(0, height - view);
  return end - top > 3 * view ? Math.max(top, end - 2 * view) : top;
}

/** A transcript's items (each with its event's seq and its kind) as rows to follow. */
export function followRows(items: readonly { readonly seq: bigint | number; readonly kind: string }[]): FollowRow[] {
  return items.map((it) => ({ key: String(it.seq), kind: it.kind }));
}

/**
 * Whether the person sent a message from here since `was` (the ids of what this device queued to send, as last seen):
 * an id that was not there. Nothing seen yet (the page just opened, or another conversation) is no sending.
 * The person's own message takes them back to the end, however far up they were (所有者裁定 2026-12-04, 工单 #241).
 */
export function sentAnew(was: ReadonlySet<string> | null, now: readonly string[]): boolean {
  return was !== null && now.some((id) => !was.has(id));
}
