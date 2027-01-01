import { SessionStatus, type Question, type QuestionItem, type Session } from "@aide/proto/session";
import { interruptionOf } from "./interruptions";
import { createdDate, dateOf, isActive, isDue, isFailed, isPutOff, needsAttention, pendingQuestion, updatedDate } from "./sessions";

// What the owner's agents are doing, as Her's name tag, the team panel and
// Work show it (docs/her-team.md §4.2, §4.3, §14.6): the sessions that wait
// for the owner, those that failed, those at work and those that are done.
// One the owner put off (稍后再看) waits for them in none of these until it is due.
// The same rules as AideKit's Team.swift, so both apps say the same.

/** What the name tag says beside Her's name, the first that holds. */
export type TeamTag =
  | { kind: "waiting"; agent: string } // one session waits for an answer: its coding agent
  | { kind: "needYou"; count: number } // several things wait, or a request to connect
  | { kind: "failed"; count: number }
  | { kind: "working"; count: number }
  | { kind: "quiet" };

export interface TeamState {
  /** Waiting for an answer, the latest first. */
  waiting: Session[];
  /** Requests to connect that wait. */
  requests: number;
  /** Stopped by a failure the owner has not put away (工单 #306), the latest first. */
  failed: Session[];
  /** Put off by the owner until a time that has come, the latest first; one that asks is among waiting. */
  due: Session[];
  /** At work, the newest first. */
  running: Session[];
  /** Neither at work nor failed nor in need of the owner nor left unfinished (工单 #306), the latest first. */
  finished: Session[];
  tag: TeamTag;
  /** The coding agents at work, each once, in the order of their sessions. */
  runningAgents: string[];
}

/** Lists' states with no request waiting, as worked out: many parts of a screen ask for the same list's. */
const states = new WeakMap<Session[], TeamState>();

/** The team's state from the sessions the app holds (archived ones are no part of it) and the requests to connect. */
export function teamState(sessions: Session[], requests = 0): TeamState {
  const known = requests === 0 ? states.get(sessions) : undefined;
  if (known) return known;
  const visible = sessions.filter((s) => s.status !== SessionStatus.ARCHIVED);
  const latest = (list: Session[]) => list.sort((a, b) => updatedDate(b).getTime() - updatedDate(a).getTime());
  const waiting = latest(visible.filter((s) => s.status === SessionStatus.WAITING_INPUT && needsAttention(s)));
  const failed = latest(visible.filter((s) => isFailed(s) && needsAttention(s) && !isDue(s)));
  const due = latest(visible.filter((s) => isDue(s) && s.status !== SessionStatus.WAITING_INPUT));
  const running = visible.filter(isActive).sort((a, b) => createdDate(b).getTime() - createdDate(a).getTime());
  const finished = latest(visible.filter((s) => !isActive(s) && !isFailed(s) && !needsAttention(s) && !isPutOff(s) && !interruptionOf(s)));
  const needYou = waiting.length + requests + due.length;
  const tag: TeamTag =
    waiting.length === 1 && needYou === 1 ? { kind: "waiting", agent: waiting[0].agent }
    : needYou > 0 ? { kind: "needYou", count: needYou }
    : failed.length > 0 ? { kind: "failed", count: failed.length }
    : running.length > 0 ? { kind: "working", count: running.length }
    : { kind: "quiet" };
  const state = { waiting, requests, failed, due, running, finished, tag, runningAgents: [...new Set(running.map((s) => s.agent))] };
  if (requests === 0) states.set(sessions, state);
  return state;
}

/**
 * What waits on the owner, in turn (工单 #295 条目 3): the sessions the overview's 需要你处理 lists, those asking first,
 * then those whose turn failed, then those put off and due, each the latest first. A finished result not opened yet (done_unseen) is not one of
 * them (the owner's ruling, 2026-12-17).
 */
export function pendingQueue(sessions: Session[]): Session[] {
  const team = teamState(sessions);
  return [...team.waiting, ...team.failed, ...team.due];
}

/** The sessions the owner put off, the first to come back first. */
export function putOffSessions(sessions: Session[]): Session[] {
  const until = (s: Session) => dateOf(s.later?.until)?.getTime() ?? 0;
  return sessions.filter((s) => isPutOff(s) && s.status !== SessionStatus.ARCHIVED).sort((a, b) => until(a) - until(b));
}

/**
 * The session to go to from current in that queue: the one after it, round to the first; the first when current is
 * not in it (answered meanwhile, or another page); undefined when nothing else waits.
 */
export function nextPending(sessions: Session[], current?: string): Session | undefined {
  const queue = pendingQueue(sessions);
  const i = queue.findIndex((s) => s.sessionId === current);
  if (i < 0) return queue[0];
  return queue.length > 1 ? queue[(i + 1) % queue.length] : undefined;
}

/**
 * Once the question of the session `answered` is: the next session that asks the owner something, in the queue's
 * order. None while that one asks another thing already (`questionId`: what was answered), which comes first.
 */
export function nextQuestion(sessions: Session[], answered: string, questionId: string): Session | undefined {
  const asks = pendingQueue(sessions).filter((s) => pendingQuestion(s));
  const own = asks.find((s) => s.sessionId === answered);
  if (own && pendingQuestion(own)?.questionId !== questionId) return undefined;
  return asks.find((s) => s !== own);
}

/**
 * The item one click can answer: a single, non-secret choice, with any other items optional. The item, not only
 * its options, so that an optional field before it cannot receive the answer.
 */
export function quickChoice(q: Question): QuestionItem | undefined {
  const items = q.items.length === 1 ? q.items : q.items.filter((i) => !i.optional);
  const item = items.length === 1 ? items[0] : undefined;
  return item && item.options.length > 0 && !item.multiSelect && !item.secret ? item : undefined;
}
