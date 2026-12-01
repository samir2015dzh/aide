// A session's conversation as its page shows it (the other apps' timeline, the basic view): the owner's messages, the
// agent's (a reply being written grows, then is written), its tools (one line each, with how they went), messages
// from other agents, failures in words, and the question waiting, if any.

import { Question, SessionEvent } from '../core/gen/session';
import { failureWords, t } from './Words';

export const MINE = 1;
export const AGENT = 2;
export const TOOL = 3;
export const NOTE = 4;

export class Item {
  kind: number = 0;
  id: string = '';
  text: string = '';
  writing: boolean = false;
  result: string = '';
  bad: boolean = false;
}

function item(kind: number, id: string, text: string): Item {
  const i = new Item();
  i.kind = kind;
  i.id = id;
  i.text = text;
  return i;
}

export class Timeline {
  items: Item[] = [];
  lastSeq: number = 0;
  /** The question waiting for the owner (asked and not yet resolved). */
  question: Question | null = null;
  private draft: number = -1;
  private tools: Map<string, number> = new Map<string, number>();
  private n: number = 0;

  add(e: SessionEvent): void {
    if (e.seq > 0) {
      if (e.seq <= this.lastSeq) return; // seen already (a stream started again from before)
      this.lastSeq = e.seq;
    }
    const id = e.seq > 0 ? 'e' + e.seq : 'x' + (this.n++);
    if (e.userMessage !== null) {
      this.items.push(item(MINE, id, e.userMessage.text));
    } else if (e.agentDraft !== null) {
      const d = e.agentDraft;
      if (this.draft >= 0) {
        const it = this.items[this.draft];
        it.text = d.whole ? d.text : it.text + d.text;
        it.writing = true;
        this.items[this.draft] = this.copy(it);
      } else {
        const it = item(AGENT, id, d.text);
        it.writing = true;
        this.items.push(it);
        this.draft = this.items.length - 1;
      }
    } else if (e.agentMessage !== null) {
      if (this.draft >= 0) {
        const it = this.copy(this.items[this.draft]);
        it.text = e.agentMessage.text;
        it.writing = false;
        this.items[this.draft] = it;
      } else this.items.push(item(AGENT, id, e.agentMessage.text));
      this.draft = -1;
    } else if (e.toolCall !== null) {
      const c = e.toolCall;
      const title = c.title !== '' ? c.title : c.name !== '' ? c.name : t('Tool', '工具');
      this.items.push(item(TOOL, id, c.summary !== '' ? title + ' · ' + c.summary : title));
      if (c.callId !== '') this.tools.set(c.callId, this.items.length - 1);
    } else if (e.toolResult !== null) {
      const r = e.toolResult;
      const at = this.tools.get(r.callId);
      if (at !== undefined) {
        const it = this.copy(this.items[at]);
        it.result = r.summary;
        it.bad = r.isError;
        this.items[at] = it;
      }
    } else if (e.messageReceived !== null) {
      const m = e.messageReceived;
      const from = m.fromName !== '' ? m.fromName : t('an agent', '某个 agent');
      this.items.push(item(NOTE, id, t(`From ${from}: `, `来自 ${from}：`) + m.text));
    } else if (e.questionAsked !== null) {
      this.question = e.questionAsked.question;
    } else if (e.questionResolved !== null) {
      if (this.question !== null && e.questionResolved.questionId === this.question.questionId) this.question = null;
    } else if (e.turnCompleted !== null) {
      this.draft = -1;
      if (e.turnCompleted.isError) {
        const it = item(NOTE, id, failureWords(e.turnCompleted.failure));
        it.bad = true;
        this.items.push(it);
      }
    } else if (e.error !== null) {
      const it = item(NOTE, id, failureWords(e.error.failure));
      it.bad = true;
      this.items.push(it);
    }
  }

  /** A new object for a changed item, so the list sees the change. */
  private copy(i: Item): Item {
    const c = new Item();
    c.kind = i.kind;
    c.id = i.id + '+';
    c.text = i.text;
    c.writing = i.writing;
    c.result = i.result;
    c.bad = i.bad;
    return c;
  }
}
