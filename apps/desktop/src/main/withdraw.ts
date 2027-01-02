// Which notifications are no longer news (工单 #291 #42): kept apart from Electron so `node --test` checks it.

/**
 * What a session's notifications are measured against: its question waiting, its finished turn not read yet, the time it
 * was put off to come and not looked at.
 */
export type SessionNow = { question: boolean; unread: boolean; due: boolean };

/** The session a notification is about, and of what: `session-<kind>-<id>`, `quiet-<id>`, `burn-<id>`, `answer-<id>` (notify.ts). */
export function noticeOf(id: string): { kind: string; sessionId: string } | undefined {
  const m = /^session-(started|question|failed|turnDone|later)-(.+)$/.exec(id) ?? /^(quiet|burn|answer)-(.+)$/.exec(id);
  return m ? { kind: m[1], sessionId: m[2] } : undefined;
}

/**
 * Whether a notification shown is to go: every one of the session whose page is in front of the owner (front), a
 * question (or an answer to it that did not go) once it is answered, a finished turn once it is read, one put off once it
 * is opened or put off again. A session not in the list is left as it is: the list
 * may be on its way again.
 */
export function stale(id: string, sessions: ReadonlyMap<string, SessionNow>, front: string): boolean {
  const n = noticeOf(id);
  if (!n) return false;
  if (front !== "" && n.sessionId === front) return true;
  const s = sessions.get(n.sessionId);
  if (!s) return false;
  if (n.kind === "question" || n.kind === "answer") return !s.question;
  if (n.kind === "turnDone") return !s.unread;
  if (n.kind === "later") return !s.due;
  return false;
}
