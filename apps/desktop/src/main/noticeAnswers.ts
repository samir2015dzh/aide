import type { Question } from "@aide/proto/session";

// What of a question its notification can answer: kept apart from Electron so `node --test` checks it.

/** The buttons a notification has room for, its reply among them: Windows shows no more than five. */
const MOST = 5;

/** The answers a notification offers: a button for each option, and words of one's own where the question takes them. */
export type NoticeAnswers = { itemId: string; options: string[]; reply: boolean };

/**
 * A question of one single choice: its options, or none of them when there is no room for all (some alone would read
 * as all there are). Undefined: it is answered on its page only.
 */
export function noticeAnswers(q: Question): NoticeAnswers | undefined {
  const [it] = q.items;
  if (q.items.length !== 1 || it.options.length === 0 || it.multiSelect || it.secret) return undefined;
  const options = it.options.length + (it.allowOther ? 1 : 0) <= MOST ? it.options.map((o) => o.label) : [];
  return options.length > 0 || it.allowOther ? { itemId: it.id, options, reply: it.allowOther } : undefined;
}
