// How a conversation is read by segments (工单 #308): its last events first, the earlier ones as the person scrolls
// up. The same rule on Android (SessionFeed.kt). Plain functions, no module imported: node --test loads this file.

/** An event as far as reading by segments goes: its seq, and what it is. */
export type Sequenced = { seq: bigint; kind: { case?: string; value?: unknown } };

/** What is held of a conversation: events that follow one another; whole: from its first one. */
export type Segment<E> = { events: E[]; whole: boolean };

/** How many events are read at a time: a few screens of a conversation, some tens of KB from another machine. */
export const eventSegment = 200;
/** How many are read at a time when they are needed at once (to a search hit, across one long run of tools): the most a machine gives. */
export const eventSegmentMost = 1000;

/**
 * Whether opening a conversation reads its last segment apart, then follows it; else it is followed from the last
 * event held (0: from its start), which reads no more than a segment. known: its last event as the list knows it (0: not known).
 */
export function readsTail(heldLast: bigint, known: bigint): boolean {
  if (heldLast === 0n) return known === 0n || known > BigInt(eventSegment);
  return known > heldLast + BigInt(eventSegment);
}

/** The last segment read, with what was held: one after the other when nothing is missing between, else the segment alone. */
export function joinTail<E extends Sequenced>(held: Segment<E>, page: E[], moreBefore: boolean): Segment<E> {
  const last = held.events.at(-1)?.seq ?? 0n;
  if (page.length === 0) return { events: held.events, whole: held.whole || held.events.length === 0 };
  if (last === 0n || page[0].seq > last + 1n) return { events: page, whole: !moreBefore };
  return { events: [...held.events, ...page.filter((e) => e.seq > last)], whole: held.whole || !moreBefore };
}

/** An earlier page before what is held, each event once. */
export function joinEarlier<E extends Sequenced>(held: Segment<E>, page: E[], moreBefore: boolean): Segment<E> {
  const first = held.events[0]?.seq;
  const earlier = first === undefined ? page : page.filter((e) => e.seq < first);
  return { events: earlier.length ? [...earlier, ...held.events] : held.events, whole: !moreBefore || page.length === 0 };
}

/** The held events after the last gap between them: a copy kept by a version that read from the start could have one. */
export function unbroken<E extends Sequenced>(held: Segment<E>): Segment<E> {
  for (let i = held.events.length - 1; i > 0; i--) {
    if (held.events[i].seq > held.events[i - 1].seq + 1n) return { events: held.events.slice(i), whole: false };
  }
  return held;
}

/** Where a conversation can start to be shown: a turn, a message. Never in a run of tools, which is one row. */
function starts(e: Sequenced): boolean {
  const v = e.kind.value as { text?: string } | undefined;
  return e.kind.case === "turnStarted" || e.kind.case === "userMessage" || (e.kind.case === "agentMessage" && (v?.text ?? "").trim() !== "");
}

/**
 * The events to show of those held: all of a whole conversation; else from the first turn or message, so that a run of
 * tools cut by the segment's edge does not show in part, then change its row as the rest comes in above it. from: where
 * it shows from already, kept as events come in at the end.
 */
export function shownOf<E extends Sequenced>(held: Segment<E>, from?: bigint): E[] {
  if (held.whole) return held.events;
  const i = held.events.findIndex(from === undefined ? starts : (e) => e.seq >= from);
  return i > 0 ? held.events.slice(i) : held.events;
}

/**
 * Whether more is read by itself after the first segment, up to eventSegmentMost: back to the start of the turn the
 * conversation ends in, which what its page works out of that turn needs (its clock, its checklist, its whole reply to copy).
 */
export function readsOn(held: Segment<Sequenced>): boolean {
  return !held.whole && held.events.length > 0 && held.events.length < eventSegmentMost && !held.events.some((e) => e.kind.case === "turnStarted");
}
