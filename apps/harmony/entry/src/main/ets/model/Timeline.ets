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
  done: boolean = false;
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
  private questions: Question[] = [];
  private resolvedIds: Set<string> = new Set<string>();
  private draft: number = -1;
  private tools: Map<string, number> = new Map<string, number>();
  private rev: number = 0;

  private finishDraft(): void {
    if (this.draft < 0) return;
    const it = this.copy(this.items[this.draft]);
    it.writing = false;
    this.items[this.draft] = it;
    this.draft = -1;
  }

  /** Syncs pending question state from the session snapshot (clears stale questions after daemon restart/crash). */
  syncPending(pending: Question | null): void {
    if (pending === null) {
      this.questions = [];
      this.question = null;
      return;
    }
    if (this.resolvedIds.has(pending.questionId)) return;
    const rest = this.questions.filter((q: Question) => q.questionId !== pending.questionId);
    this.questions = [pending].concat(rest);
    this.question = pending;
  }

  add(e: SessionEvent): void {
    if (e.seq > 0) {
      if (e.seq <= this.lastSeq) return; // seen already (a stream started again from before)
      this.lastSeq = e.seq;
    }
    const id = e.seq > 0 ? 'e' + e.seq : 'x' + (++this.rev);
    if (e.userMessage !== null) {
      this.finishDraft();
      this.items.push(item(MINE, id, e.userMessage.text));
    } else if (e.agentDraft !== null) {
      const d = e.agentDraft;
      if (this.draft >= 0) {
        const it = this.copy(this.items[this.draft]);
        it.text = d.whole ? d.text : it.text + d.text;
        it.writing = true;
        this.items[this.draft] = it;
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
      this.finishDraft();
      const c = e.toolCall;
      const title = c.title !== '' ? c.title : c.name !== '' ? c.name : t('Tool', '工具');
      this.items.push(item(TOOL, id, c.summary !== '' ? title + ' · ' + c.summary : title));
      if (c.callId !== '') this.tools.set(c.callId, this.items.length - 1);
    } else if (e.toolResult !== null) {
      const r = e.toolResult;
      const at = this.tools.get(r.callId);
      if (at !== undefined) {
        const it = this.copy(this.items[at]);
        it.done = true;
        it.result = r.summary;
        it.bad = r.isError;
        this.items[at] = it;
      }
    } else if (e.messageReceived !== null) {
      const m = e.messageReceived;
      const from = m.fromName !== '' ? m.fromName : t('an agent', '某个 agent');
      this.items.push(item(NOTE, id, t(`From ${from}: `, `来自 ${from}：`) + m.text));
    } else if (e.status !== null && e.status.reason === 'dsh_by_itself') {
      // DSH Desktop can't run it now; and there again (docs/dsh-takeover.md §7.4).
      this.items.push(item(NOTE, id, t('DSH Desktop can\'t be used right now, so a separate DSH started by Aide (ACP) runs this session. It moves back once DSH Desktop is open.', 'DSH Desktop 现在用不了，这个会话先由 Aide 另外启动的 DSH（ACP）来跑。打开 DSH Desktop 后会自动切回去。')));
    } else if (e.status !== null && e.status.reason === 'dsh_desktop') {
      this.items.push(item(NOTE, id, t('DSH Desktop is open again and runs this session.', 'DSH Desktop 已经打开，这个会话已切回去跑。')));
    } else if (e.questionAsked !== null && e.questionAsked.question !== null) {
      const q = e.questionAsked.question;
      this.resolvedIds.delete(q.questionId);
      this.questions = this.questions.filter((x: Question) => x.questionId !== q.questionId).concat([q]);
      this.question = this.questions[0];
    } else if (e.questionResolved !== null) {
      const qid = e.questionResolved.questionId;
      this.resolvedIds.add(qid);
      this.questions = this.questions.filter((x: Question) => x.questionId !== qid);
      this.question = this.questions.length > 0 ? this.questions[0] : null;
    } else if (e.turnCompleted !== null) {
      this.finishDraft();
      if (e.turnCompleted.isError) {
        // Cut short before they answered: nobody can say whether they took effect (工单 #323).
        this.tools.forEach((at: number) => {
          if (this.items[at].done) return;
          const it = this.copy(this.items[at]);
          it.done = true;
          it.result = t('Result unknown', '结果未知');
          this.items[at] = it;
        });
        const it = item(NOTE, id, failureWords(e.turnCompleted.failure));
        it.bad = true;
        this.items.push(it);
      }
    } else if (e.error !== null) {
      this.finishDraft();
      const it = item(NOTE, id, failureWords(e.error.failure));
      it.bad = true;
      this.items.push(it);
    }
  }

  /** A new object for a changed item, so the list sees the change. */
  private copy(i: Item): Item {
    const c = new Item();
    c.kind = i.kind;
    c.id = 'm' + (++this.rev);
    c.text = i.text;
    c.writing = i.writing;
    c.done = i.done;
    c.result = i.result;
    c.bad = i.bad;
    return c;
  }
}
