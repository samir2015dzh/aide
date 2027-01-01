import { timestampDate, type Timestamp } from "@bufbuild/protobuf/wkt";
import { FailureKind, MessageRoute, SendMode, SessionStatus, SteerSupport, type Question, type Session, type SessionCursor } from "@aide/proto/session";
import { codingAgentTitle } from "./agents";
import { isYesterday, sameDay, withinWeek } from "./calendar";
import { t } from "./i18n";
import { isUnseen } from "./states";
import { trimWhitespace } from "./text";

// What the main window shows about sessions (the list, search, the
// overview), worked out from the sessions alone so it can be checked
// without a window.

/** A timestamp's date; undefined for an unset timestamp. */
export function dateOf(ts: Timestamp | undefined): Date | undefined {
  return ts && ts.seconds > 0n ? timestampDate(ts) : undefined;
}

/** Before any session, for one without timestamps. */
const distantPast = new Date("0001-01-01T00:00:00Z");

/** The title, or the project for a session from an older machine. */
export function displayTitle(s: Session): string {
  return s.title === "" ? s.projectId : s.title;
}

/** Put off by the owner (稍后再看, Session.later) and its time not come yet: it needs them for nothing. */
export function isPutOff(s: Session): boolean {
  return s.later !== undefined && !s.later.due;
}

/** The time it was put off to has come: theirs to look at, until they open it. */
export function isDue(s: Session): boolean {
  return (s.later?.due ?? false) && s.status !== SessionStatus.UNSPECIFIED && s.status !== SessionStatus.ARCHIVED;
}

/** Waiting on the owner, stopped by a failure they have not put away (工单 #306), or due again; not one put off. */
export function needsAttention(s: Session): boolean {
  return !isPutOff(s) && (isDue(s) || s.status === SessionStatus.WAITING_INPUT || (isFailed(s) && !s.interruptionDismissed));
}

/** Crashed, or its last turn failed (a turn stopped on purpose did not fail). */
export function isFailed(s: Session): boolean {
  return (
    s.status === SessionStatus.CRASHED ||
    (s.status !== SessionStatus.WAITING_INPUT &&
      s.status !== SessionStatus.UNSPECIFIED && // not known now (withKnownState)
      s.status !== SessionStatus.ARCHIVED &&
      s.progress?.lastFailure !== undefined &&
      s.progress.lastFailure.kind !== FailureKind.INTERRUPTED)
  );
}

/** Finished well, its result not opened by the owner yet (done_unseen) nor put off. */
export function isDoneUnseen(s: Session): boolean {
  return !isPutOff(s) && s.status === SessionStatus.IDLE && s.progress?.lastFailure === undefined && isUnseen(s);
}

export function isActive(s: Session): boolean {
  return (
    s.status === SessionStatus.QUEUED || s.status === SessionStatus.PREPARING || s.status === SessionStatus.RUNNING
  );
}

/** Where a message sent while a turn runs goes: into that turn (插话), or the next one (排队). */
export type SendWay = "steer" | "queue";

/**
 * The ways the owner's message can go while the session's turn runs (工单 #302): steer when its agent takes one
 * mid-turn, else why it only waits. Undefined when there is nothing to choose: no turn runs, it asks (the message is
 * the answer), or its machine does not know the choice and would not honour it.
 */
export function sendWays(s: Session): { steer: true } | { steer: false; why: "agent" | "turn" } | undefined {
  if (s.status !== SessionStatus.RUNNING) return undefined;
  switch (s.steer) {
    case SteerSupport.YES:
      return { steer: true };
    case SteerSupport.AGENT_CANNOT:
      return { steer: false, why: "agent" };
    case SteerSupport.OTHERS_TURN:
      return { steer: false, why: "turn" };
    default:
      return undefined;
  }
}

/** The way as a request says it; one without a choice leaves it to the machine, as before there was one. */
export function sendMode(way: SendWay | undefined): SendMode {
  return way === "steer" ? SendMode.STEER : way === "queue" ? SendMode.QUEUE : SendMode.UNSPECIFIED;
}

/** Whether the message with this id waits for the next turn, and whether it was to go into the running one; else unspecified. */
export function queuedRoute(s: Session | undefined, clientMessageId: string): MessageRoute {
  return s?.queuedMessages.find((q) => q.clientMessageIds.includes(clientMessageId))?.route ?? MessageRoute.UNSPECIFIED;
}

/** A turn that the owner can interrupt. */
export function isInterruptible(s: Session): boolean {
  return isActive(s) || s.status === SessionStatus.WAITING_INPUT;
}

export function isArchivable(s: Session): boolean {
  return s.status === SessionStatus.IDLE || s.status === SessionStatus.CRASHED;
}

export function updatedDate(s: Session): Date {
  return dateOf(s.updatedAt) ?? distantPast;
}

export function createdDate(s: Session): Date {
  return dateOf(s.createdAt) ?? updatedDate(s);
}

/** The question the agent waits on, if any. */
export function pendingQuestion(s: Session): Question | undefined {
  return s.status === SessionStatus.WAITING_INPUT ? s.progress?.pendingQuestion : undefined;
}

/**
 * What a page showing s, in front of the owner, has to tell its machine (MarkSessionSeen, opened): a key that
 * changes with what is new to the owner (a finished turn not opened, a question the owner was not marked at, the time
 * it was put off to), or "" when nothing is (or its machine keeps nothing seen, or its state is not known now).
 */
export function openedNews(s: Session): string {
  if (s.seen === undefined || s.status === SessionStatus.UNSPECIFIED) return "";
  const q = pendingQuestion(s);
  const asks = q !== undefined && !(s.seen.questionId === q.questionId && s.seen.questionPresent);
  const due = isDue(s);
  return isUnseen(s) || asks || due ? `${s.progress?.turnCount ?? 0}/${asks ? q.questionId : ""}${due ? "/due" : ""}` : "";
}

/** The turn in progress, or the last one (turn_count counts finished ones). */
export function currentTurn(s: Session): number {
  return (s.progress?.turnCount ?? 0) + (isActive(s) || s.status === SessionStatus.WAITING_INPUT ? 1 : 0);
}

/**
 * Whether a is a later state of its session than b: it has more events, or
 * as many and changed no earlier (a change without an event, such as a new
 * diff stat, only moves updated_at).
 */
export function isLaterState(a: Session, b: Session): boolean {
  const ea = a.progress?.lastEventSeq ?? 0n;
  const eb = b.progress?.lastEventSeq ?? 0n;
  return ea !== eb ? ea > eb : updatedDate(a) >= updatedDate(b);
}

/**
 * The list with changes applied (a page, or what a watch pushed): each
 * session replaces an earlier state of itself, or joins the list. An
 * earlier state than the list's is dropped: a page can arrive after a
 * watch told of something newer. Deleted sessions leave the list.
 *
 * What the owner has seen of a session is kept whichever state is: of the
 * same finished turns, the more seen (工单 #285). Seeing moves neither a
 * session's events nor its time, so a state that says it was seen can
 * compare as earlier than the one held (the machine restarted, and an
 * older machine reads its sessions back earlier than it showed them): its
 * result stayed "new" here however often it was opened.
 */
export function mergeSessions(list: Session[], changes: Session[], deleted: string[] = []): Session[] {
  if (deleted.length > 0) list = list.filter((s) => !deleted.includes(s.sessionId));
  if (changes.length === 0) return list;
  const out = [...list];
  const at = new Map(out.map((s, i) => [s.sessionId, i]));
  for (const c of changes) {
    const i = at.get(c.sessionId);
    if (i === undefined) {
      at.set(c.sessionId, out.length);
      out.push(c);
    } else if (isLaterState(c, out[i])) {
      out[i] = withSeen(c, out[i]);
    } else {
      out[i] = withSeen(out[i], c);
    }
  }
  return out;
}

/** a, with what b says the owner has seen of the same finished turns when that is more (a itself otherwise). */
export function withSeen(a: Session, b: Session): Session {
  const turns = a.progress?.turnCount ?? 0;
  if (!a.seen || !b.seen || (b.progress?.turnCount ?? 0) !== turns || b.seen.turns <= a.seen.turns) return a;
  return { ...a, seen: { ...a.seen, turns: b.seen.turns } };
}

/** Where a page ends, as a date and id to compare (undefined: the end of the list, past everything). */
function cursorKey(c: SessionCursor | undefined): [number, string] {
  return c ? [dateOf(c.updatedAt)?.getTime() ?? 0, c.sessionId] : [-Infinity, ""];
}

/**
 * Where older pages go on after the first page was listed again (a
 * reconnect, or a machine that came back): from the newer of where the
 * loaded pages ended and where the new first page ends, so nothing in
 * between is skipped. undefined: no more.
 */
export function relistedCursor(loaded: SessionCursor | undefined, first: SessionCursor | undefined): SessionCursor | undefined {
  const [la, li] = cursorKey(loaded);
  const [fa, fi] = cursorKey(first);
  return la > fa || (la === fa && li > fi) ? loaded : first;
}

/** Newest first. */
function byNewest(a: Date, b: Date): number {
  return b.getTime() - a.getTime();
}

/** How the session list groups its sessions. */
export const sessionGroupings = ["sender", "status", "date", "project", "agent", "machine"] as const;
export type SessionGrouping = (typeof sessionGroupings)[number];

/**
 * How the session list is laid out: its grouping, which way it sorts by
 * last activity, and whether each row shows its metadata line (grant,
 * coding agent, project and time).
 */
export interface SessionView {
  group: SessionGrouping;
  newestFirst: boolean;
  metadata: boolean;
}

export function sessionView(v: Partial<SessionView> = {}): SessionView {
  return { group: "status", newestFirst: true, metadata: true, ...v };
}

/** A section's key: a state or a day (titled by bucketTitle), who sent the work (a client id, or "owner"), a project, a coding agent, a machine id, "pinned" or "archived". */
export type SessionBucket = "attention" | "unseen" | "active" | "done" | "today" | "yesterday" | "week" | "earlier" | "pinned" | "archived";

/** A section of the list, by its title. */
export function bucketTitle(b: SessionBucket): string {
  return t(`bucket.${b}`);
}

const statusOrder: SessionBucket[] = ["attention", "unseen", "active", "done"];
const dayOrder: SessionBucket[] = ["today", "yesterday", "week", "earlier"];

/**
 * Needs the owner, has a result the owner has not opened, runs, or is done. One whose state is not known now (its
 * machine is lost: withKnownState) stays with what it last was at, in progress, unopened or done, never needing the
 * owner, who can do nothing about it until it is back (docs/session-states.md §5). An unopened result stays until the
 * owner opens it.
 */
export function statusOf(s: Session, lastKnown?: (id: string) => Session | undefined): SessionBucket {
  if (s.status === SessionStatus.UNSPECIFIED) {
    const was = lastKnown?.(s.sessionId);
    if (was && (isActive(was) || was.status === SessionStatus.WAITING_INPUT)) return "active";
    return s.progress?.lastFailure === undefined && isUnseen(s) && !isPutOff(s) ? "unseen" : "done";
  }
  return needsAttention(s) ? "attention" : isDoneUnseen(s) ? "unseen" : isActive(s) ? "active" : "done";
}

/** The day it was last active; "week" is the six days before today, not the calendar week. */
export function dayOf(s: Session, now: Date): SessionBucket {
  const d = updatedDate(s);
  return sameDay(d, now) ? "today" : isYesterday(d, now) ? "yesterday" : withinWeek(d, now) ? "week" : "earlier";
}

export interface SessionSection {
  grouping: SessionGrouping | "pinned" | "archived";
  key: string;
  sessions: Session[];
}

/**
 * The list as the view lays it out, each section sorted by last activity.
 * States keep their order (needs you, unopened results, running, done); days follow the sort;
 * projects and coding agents go by name, machines in the order given
 * (unknown ones last); senders (docs/her-team.md §14.2) are Her (the client
 * ids in `her`), then the agents by their latest session, then the owner.
 * Pinned sessions (Session.pinned, 工单 #295) are a section of their own first, above the groups;
 * archived sessions, when shown, one at the end.
 */
export function sessionSections(
  sessions: Session[],
  view: SessionView,
  o: { archived: boolean; now: Date; machines?: string[]; her?: string[]; alwaysActive?: boolean; lastKnown?: (id: string) => Session | undefined },
): SessionSection[] {
  const by = new Map<string, Session[]>();
  const archived: Session[] = [];
  const pinned: Session[] = [];
  for (const s of sessions) {
    if (s.status === SessionStatus.ARCHIVED) {
      if (o.archived) archived.push(s);
      continue;
    }
    if (s.pinned) {
      pinned.push(s);
      continue;
    }
    const k = { sender: () => s.createdBy, status: () => statusOf(s, o.lastKnown), date: () => dayOf(s, o.now), project: () => s.projectId, agent: () => s.agent, machine: () => s.machineId }[view.group]();
    const list = by.get(k);
    if (list) list.push(s);
    else by.set(k, [s]);
  }
  const keys = [...by.keys()];
  const at = (k: string) => {
    const i = o.machines?.indexOf(k) ?? -1;
    return i < 0 ? Infinity : i;
  };
  // Her 0, the agents 1, the owner 2; the agents among themselves by their latest session.
  const senderRank = (k: string) => (o.her?.includes(k) ? 0 : k === "owner" ? 2 : 1);
  const latest = (k: string) => Math.max(...by.get(k)!.map((s) => updatedDate(s).getTime()));
  const order =
    view.group === "sender" ? keys.sort((a, b) => senderRank(a) - senderRank(b) || latest(b) - latest(a) || a.localeCompare(b))
    : view.group === "status" ? statusOrder
    : view.group === "date" ? (view.newestFirst ? dayOrder : [...dayOrder].reverse())
    : view.group === "project" ? keys.sort((a, b) => a.localeCompare(b))
    : view.group === "agent" ? keys.sort((a, b) => codingAgentTitle(a).localeCompare(codingAgentTitle(b)))
    : keys.sort((a, b) => at(a) - at(b) || a.localeCompare(b));
  // Oldest first is newest first turned around, also for sessions of one second (their times are kept to it).
  const sorted = (list: Session[]) => {
    list.sort((a, c) => byNewest(updatedDate(a), updatedDate(c)));
    return view.newestFirst ? list : list.reverse();
  };
  // By status, the running section stays while nothing runs, empty, so the sidebar always shows it (docs/her-team.md §16).
  const keep = o.alwaysActive && view.group === "status" && by.size > 0;
  const out: SessionSection[] = order.filter((k) => by.has(k) || (keep && k === "active")).map((k) => ({ grouping: view.group, key: k, sessions: sorted(by.get(k) ?? []) }));
  if (pinned.length) out.unshift({ grouping: "pinned", key: "pinned", sessions: sorted(pinned) });
  if (archived.length) out.push({ grouping: "archived", key: "archived", sessions: sorted(archived) });
  return out;
}

/**
 * The search palette's filter: by grant (its client id), project, coding
 * agent or machine (empty matches all), and whether archived sessions show.
 */
export interface SessionFilter {
  grant: string;
  project: string;
  agent: string;
  machine: string;
  archived: boolean;
}

export function sessionFilter(f: Partial<SessionFilter> = {}): SessionFilter {
  return { grant: "", project: "", agent: "", machine: "", archived: false, ...f };
}

export function filterMatches(f: SessionFilter, s: Session): boolean {
  return (
    (f.grant === "" || s.createdBy === f.grant) &&
    (f.project === "" || s.projectId === f.project) &&
    (f.agent === "" || s.agent === f.agent) &&
    (f.machine === "" || s.machineId === f.machine)
  );
}

/**
 * Sessions matching a search, those needing the owner first, then running
 * ones, then by when they last changed. text gives each session's
 * searchable words (title, project, grant, agent, machine).
 */
export function searchSessions(
  sessions: Session[],
  query: string,
  filter: SessionFilter,
  text: (s: Session) => string,
): Session[] {
  const q = trimWhitespace(query).toLowerCase();
  const rank = (s: Session) => (needsAttention(s) ? 0 : isDoneUnseen(s) ? 1 : isActive(s) ? 2 : 3);
  return sessions
    .filter(
      (s) =>
        (filter.archived || s.status !== SessionStatus.ARCHIVED) &&
        filterMatches(filter, s) &&
        (q === "" || text(s).toLowerCase().includes(q)),
    )
    .sort((a, c) => rank(a) - rank(c) || byNewest(updatedDate(a), updatedDate(c)));
}

/** The overview's "Today": what the sessions that ran today did. */
export interface TodayStats {
  sessions: number;
  done: number;
  failed: number;
  files: number;
  insertions: number;
  deletions: number;
  tokens: bigint;
  cost: number;
  costEstimated: boolean;
  /** Sessions started in each of the last hours, oldest first. */
  hours: { hour: number; count: number }[];
  byAgent: { agent: string; count: number }[];
}

export function todayStats(all: Session[], now: Date, hours = 9): TodayStats {
  const today = all.filter((s) => sameDay(updatedDate(s), now) || sameDay(createdDate(s), now) || isActive(s));
  const t: TodayStats = {
    sessions: today.length,
    done: today.filter(
      (s) => !isFailed(s) && (s.status === SessionStatus.IDLE || s.status === SessionStatus.ARCHIVED),
    ).length,
    failed: today.filter(isFailed).length,
    files: 0,
    insertions: 0,
    deletions: 0,
    tokens: 0n,
    cost: 0,
    costEstimated: false,
    hours: [],
    byAgent: [],
  };
  for (const s of today) {
    const d = s.progress?.diffStat;
    const u = s.progress?.usage;
    t.files += d?.filesChanged ?? 0;
    t.insertions += d?.insertions ?? 0;
    t.deletions += d?.deletions ?? 0;
    t.tokens += (u?.inputTokens ?? 0n) + (u?.outputTokens ?? 0n);
    t.cost += u?.costUsd ?? 0;
    if (u?.costEstimated) t.costEstimated = true;
  }
  const hour = now.getHours();
  for (let i = 0; i < hours; i++) {
    const h = hour - (hours - 1) + i;
    if (h < 0) {
      t.hours.push({ hour: h + 24, count: 0 });
      continue;
    }
    const count = today.filter((s) => {
      const c = createdDate(s);
      return sameDay(c, now) && c.getHours() === h;
    }).length;
    t.hours.push({ hour: h, count });
  }
  const counts = new Map<string, number>();
  for (const s of today) counts.set(s.agent, (counts.get(s.agent) ?? 0) + 1);
  t.byAgent = [...counts]
    .map(([agent, count]) => ({ agent, count }))
    .sort((a, b) => b.count - a.count || (a.agent < b.agent ? -1 : a.agent > b.agent ? 1 : 0));
  return t;
}
