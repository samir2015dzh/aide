// A session's page (design 03-session): its conversation as it comes, the question waiting answered in place,
// the owner's next message, and interrupting it. Opening it tells the machine the owner saw it.

import { promptAction } from '@kit.ArkUI';
import { Streaming } from '../core/owner';
import { ConnectError } from '../core/relay';
import { Answer, Question, QuestionItem, QuestionOption, SessionEvent, SessionStatus } from '../core/gen/session';
import { model, SendKey, WORLD_KEY } from '../model/AppModel';
import { AGENT, Item, MINE, NOTE, Timeline, TOOL } from '../model/Timeline';
import { agentTitle, humanError, stateWord, t } from '../model/Words';
import { atWork } from '../model/World';
import { MOTION_KEY, rise } from './Motion';
import { BODY, CARD_RADIUS, PAD, RADIUS, SMALL, TINY } from './Style';

/** The owner's choice for one item of a question. */
class Choice {
  selected: string[] = [];
  text: string = '';
}

@Component
export struct SessionPage {
  sessionId: string = '';
  @StorageProp(WORLD_KEY) @Watch('onWorldChange') tick: number = 0;
  @Consume('selected') selected: string;
  @StorageProp(MOTION_KEY) motion: boolean = true;
  @State items: Item[] = [];
  @State question: Question | null = null;
  @State picks: Choice[] = [];
  @State text: string = '';
  @State busy: boolean = false;
  @State failure: string = '';
  private sendKey: SendKey = new SendKey();
  private timeline: Timeline = new Timeline();
  private stream: Streaming | null = null;
  private disappeared: boolean = false;
  private scroller: Scroller = new Scroller();
  private lastSnapPendingId: string = '';
  private lastSnapSeq: number = -1;
  private initialSeq: number = 0;
  private markSeenInFlight: boolean = false;
  private markSeenAgain: boolean = false;
  private atBottom: boolean = true;
  private initialScroll: boolean = true;
  private reconnectTimer: number = -1;

  aboutToAppear(): void {
    this.disappeared = false;
    const s = model.world.sessions.get(this.sessionId);
    if (s !== undefined && s.progress !== null) {
      this.initialSeq = s.progress.lastEventSeq;
    }
    this.onWorldChange();
    void model.markSeen(this.sessionId);
    if (!model.isPaused()) this.follow();
  }

  aboutToDisappear(): void {
    this.disappeared = true;
    this.stopFollow();
    if (this.selected === this.sessionId) this.selected = '';
  }

  private stopFollow(): void {
    if (this.reconnectTimer >= 0) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = -1;
    }
    const s = this.stream;
    this.stream = null;
    if (s !== null) s.cancel();
  }

  private queueMarkSeen(): void {
    if (this.markSeenInFlight) {
      this.markSeenAgain = true;
      return;
    }
    this.markSeenInFlight = true;
    const run = async (): Promise<void> => {
      try {
        do {
          this.markSeenAgain = false;
          if (this.disappeared) return;
          await model.markSeen(this.sessionId);
        } while (this.markSeenAgain && !this.disappeared);
      } finally {
        this.markSeenInFlight = false;
      }
    };
    void run();
  }

  onWorldChange(): void {
    if (model.isPaused()) {
      this.stopFollow();
      return;
    }
    if (!this.disappeared && this.stream === null && this.reconnectTimer < 0) {
      this.follow();
    }
    const s = model.world.sessions.get(this.sessionId);
    if (s === undefined || s.progress === null) return;
    const pending = s.progress.pendingQuestion;
    const nextId = pending === null ? '' : pending.questionId;
    const snapSeq = s.progress.lastEventSeq;
    if (nextId === this.lastSnapPendingId && snapSeq === this.lastSnapSeq) return;
    this.lastSnapPendingId = nextId;
    this.lastSnapSeq = snapSeq;
    if (snapSeq < this.timeline.lastSeq) return;
    const curId = this.question === null ? '' : this.question.questionId;
    if (curId !== nextId) {
      this.timeline.syncPending(pending);
      this.syncQuestion();
    }
  }

  private syncQuestion(): void {
    const next = this.timeline.question;
    const curId = this.question === null ? '' : this.question.questionId;
    const nextId = next === null ? '' : next.questionId;
    if (curId !== nextId) {
      this.question = next;
      this.picks = next === null ? [] : next.items.map(() => new Choice());
    }
  }

  private pendingQuestions(): Question[] {
    return this.question !== null ? [this.question] : [];
  }

  /** Follows the events, starting again from the last one seen when the stream ends. */
  private follow(): void {
    if (this.disappeared || model.isPaused()) return;
    this.stopFollow();
    const s = model.events(this.sessionId, this.timeline.lastSeq, (e: SessionEvent) => {
      if (this.disappeared) return;
      this.failure = '';
      const beforeSeq = this.timeline.lastSeq;
      this.timeline.add(e);
      this.items = this.timeline.items.slice();
      this.syncQuestion();
      if (this.timeline.lastSeq > beforeSeq && this.timeline.lastSeq > this.initialSeq &&
        (e.turnCompleted !== null || e.agentMessage !== null || e.questionAsked !== null)) {
        this.queueMarkSeen();
      }
      if (this.initialScroll || this.atBottom) {
        this.initialScroll = false;
        this.scroller.scrollEdge(Edge.Bottom);
      }
    });
    this.stream = s;
    if (s === null) return;
    let stopReconnect = false;
    s.done.then(() => {
      const cur = model.world.sessions.get(this.sessionId);
      if (cur !== undefined && cur.status === SessionStatus.SESSION_STATUS_ARCHIVED) stopReconnect = true;
    }, (err: Error) => {
      if (this.disappeared || this.stream !== s) return;
      if (err instanceof ConnectError) {
        this.failure = humanError(err.code, err.reason, err.message);
        if (err.code === 'not_found' || err.code === 'permission_denied') stopReconnect = true;
      }
    }).finally(() => {
      if (!stopReconnect && !this.disappeared && !model.isPaused() && this.stream === s) {
        this.stream = null;
        this.reconnectTimer = setTimeout(() => {
          this.reconnectTimer = -1;
          if (!this.disappeared && !model.isPaused() && this.stream === null) this.follow();
        }, 2000);
      } else if (this.stream === s) {
        this.stream = null;
      }
    });
  }

  private async send(): Promise<void> {
    const text = this.text.trim();
    if (text === '' || this.busy || !this.canSend()) return;
    this.busy = true;
    const r = await model.send(this.sessionId, text, this.sendKey.of(text));
    this.busy = false;
    if (r.ok()) {
      this.text = '';
      this.sendKey.taken();
    }
    this.failure = r.error;
  }

  private async interrupt(): Promise<void> {
    const r = await model.interrupt(this.sessionId);
    if (!r.ok()) promptAction.showToast({ message: r.error });
  }

  private canAnswer(): boolean {
    const q = this.question;
    if (this.busy || q === null || this.picks.length < q.items.length) return false;
    for (let i = 0; i < q.items.length; i++) {
      if (q.items[i].optional) continue;
      if (this.picks[i].selected.length === 0 && this.picks[i].text.trim() === '') return false;
    }
    return true;
  }

  private async answer(decline: boolean): Promise<void> {
    const q = this.question;
    if (q === null || this.busy) return;
    if (!decline && !this.canAnswer()) return;
    const answers: Answer[] = [];
    if (!decline) {
      for (let i = 0; i < q.items.length; i++) {
        const a = new Answer();
        a.itemId = q.items[i].id;
        a.selected = this.picks[i].selected;
        a.text = this.picks[i].text;
        answers.push(a);
      }
    }
    this.busy = true;
    const r = await model.answer(this.sessionId, q.questionId, answers, decline);
    this.busy = false;
    this.failure = r.error;
  }

  private setMulti(i: number, label: string, checked: boolean): void {
    if (i < 0 || i >= this.picks.length) return;
    const p = this.picks[i];
    const has = p.selected.indexOf(label) >= 0;
    if (has === checked) return;
    const n = new Choice();
    n.text = p.text;
    n.selected = checked ? p.selected.concat([label]) : p.selected.filter((x: string) => x !== label);
    const all = this.picks.slice();
    all[i] = n;
    this.picks = all;
  }

  private setSingle(i: number, label: string): void {
    if (i < 0 || i >= this.picks.length) return;
    const p = this.picks[i];
    const n = new Choice();
    n.text = p.text;
    n.selected = [label];
    const all = this.picks.slice();
    all[i] = n;
    this.picks = all;
  }

  @Builder
  bubble(it: Item) {
    if (it.kind === MINE) {
      Row() {
        Blank()
        Text(it.text).fontSize(BODY).fontColor($r('app.color.text_on_accent'))
          .padding({ left: 12, right: 12, top: 8, bottom: 8 })
          .backgroundColor($r('app.color.accent')).borderRadius(CARD_RADIUS)
          .constraintSize({ maxWidth: '80%' })
      }.width('100%')
    } else if (it.kind === AGENT) {
      Text(it.text + (it.writing ? ' …' : '')).fontSize(BODY).fontColor($r('app.color.text_1')).width('100%')
        .copyOption(CopyOptions.LocalDevice)
    } else if (it.kind === TOOL) {
      Row({ space: 8 }) {
        Text(it.text).fontSize(TINY).fontColor($r('app.color.text_1')).maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis }).layoutWeight(1)
        if (it.done || it.result !== '' || it.bad) {
          Text(it.bad ? '✕' : '✓').fontSize(TINY).fontColor(it.bad ? $r('app.color.error_text') : $r('app.color.success_text'))
        }
      }
      .width('100%').height(40).padding({ left: 12, right: 12 })
      .borderRadius(RADIUS).border({ width: 1, color: $r('app.color.divider') })
      .backgroundColor($r('app.color.surface_sunken'))
    } else if (it.kind === NOTE) {
      Text(it.text).fontSize(SMALL).fontColor(it.bad ? $r('app.color.error_text') : $r('app.color.text_2')).width('100%')
    }
  }

  build() {
    NavDestination() {
      Column() {
        Row({ space: 8 }) {
          Text(this.subtitle()).fontSize(TINY).fontWeight(FontWeight.Medium).fontColor($r('app.color.accent_on_subtle'))
            .padding({ left: 10, right: 10, top: 4, bottom: 4 }).borderRadius(14)
            .backgroundColor($r('app.color.accent_subtle'))
          Blank()
          if (this.working()) {
            Button(t('Interrupt', '打断')).fontSize(SMALL).height(32).backgroundColor(Color.Transparent)
              .fontColor($r('app.color.accent_text')).border({ width: 1, color: $r('app.color.control_border') })
              .onClick(() => { void this.interrupt(); })
              .transition(rise(this.motion))
          }
        }.width('100%').padding({ left: PAD, right: PAD, bottom: 4 })
        Scroll(this.scroller) {
          Column({ space: 12 }) {
            ForEach(this.items, (it: Item) => {
              this.bubble(it)
            }, (it: Item) => it.id)
            ForEach(this.pendingQuestions(), (q: Question) => {
              Column({ space: 6 }) {
                Text(t('Waiting for your answer', '在等你回答')).fontSize(TINY).fontWeight(FontWeight.Medium).fontColor($r('app.color.caution_text'))
                ForEach(q.items, (item: QuestionItem, i: number) => {
                  Column({ space: 4 }) {
                    Text(item.text !== '' ? item.text : item.header).fontSize(BODY).fontColor($r('app.color.text_1')).width('100%')
                    ForEach(item.options, (o: QuestionOption) => {
                      Row({ space: 10 }) {
                        if (item.multiSelect) {
                          Checkbox().select(this.picks.length > i && this.picks[i].selected.indexOf(o.label) >= 0)
                            .onChange((checked: boolean) => { this.setMulti(i, o.label, checked); })
                        } else {
                          Radio({ value: o.label, group: q.questionId + ':' + item.id })
                            .checked(this.picks.length > i && this.picks[i].selected.indexOf(o.label) >= 0)
                            .onChange((on: boolean) => { if (on) this.setSingle(i, o.label); })
                        }
                        Text(o.label).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
                      }.width('100%').padding({ top: 4, bottom: 4 })
                    }, (o: QuestionOption) => q.questionId + ':' + item.id + ':' + o.label)
                    if (item.allowOther || item.options.length === 0) {
                      TextInput({ placeholder: t('Your answer', '你的回答'), text: this.picks.length > i ? this.picks[i].text : '' })
                        .type(item.secret ? InputType.Password : InputType.Normal)
                        .onChange((v: string) => {
                          if (i < 0 || i >= this.picks.length) return;
                          const all = this.picks.slice();
                          const n = new Choice();
                          n.selected = all[i].selected;
                          n.text = v;
                          all[i] = n;
                          this.picks = all;
                        })
                    }
                  }
                }, (item: QuestionItem) => q.questionId + ':' + item.id)
                Row() {
                  Button(t('Don\'t answer', '不回答')).backgroundColor(Color.Transparent).fontColor($r('app.color.accent_text'))
                    .enabled(!this.busy).onClick(() => { void this.answer(true); })
                  Blank()
                  Button(t('Answer', '回答')).backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
                    .enabled(this.canAnswer()).onClick(() => { void this.answer(false); })
                }.width('100%').margin({ top: 6 })
              }
              .padding({ left: 16, right: 16, top: 14, bottom: 14 })
              .borderRadius(CARD_RADIUS)
              .backgroundColor($r('app.color.surface_card'))
              .shadow({ radius: 8, color: '#1A000000', offsetY: 2 })
              .transition(rise(this.motion))
            }, (q: Question) => q.questionId)
          }.padding({ left: PAD, right: PAD, top: 12, bottom: 12 })
        }
        .layoutWeight(1).align(Alignment.Top).edgeEffect(EdgeEffect.Spring)
        .onScrollEdge((side: Edge) => {
          if (side === Edge.Bottom) this.atBottom = true;
        })
        .onDidScroll((_x: number, yOffset: number) => {
          if (yOffset < 0) this.atBottom = false;
          else if (this.scroller.isAtEnd()) this.atBottom = true;
        })
        if (this.failure !== '') {
          Text(this.failure).fontSize(SMALL).fontColor($r('app.color.error_text')).width('100%').padding({ left: PAD, right: PAD })
            .transition(rise(this.motion))
        }
        if (this.canSend()) {
          Row({ space: 8 }) {
            TextArea({ placeholder: t('Message', '发消息'), text: this.text })
              .layoutWeight(1).constraintSize({ minHeight: 40, maxHeight: 140 })
              .enabled(!this.busy)
              .onChange((v: string) => { this.text = v; })
            Button('↑').width(40).height(40).fontSize(18).type(ButtonType.Circle)
              .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
              .enabled(!this.busy && this.text.trim() !== '')
              .onClick(() => { void this.send(); })
          }
          .padding({ left: 12, right: 12, top: 8, bottom: 10 })
          .border({ width: { top: 1 }, color: $r('app.color.divider') })
        } else {
          Text(this.readOnlyReason()).fontSize(SMALL).fontColor($r('app.color.text_2'))
            .width('100%').padding({ left: PAD, right: PAD, top: 10, bottom: 12 })
            .border({ width: { top: 1 }, color: $r('app.color.divider') })
        }
      }
      .width('100%').height('100%')
      .backgroundColor($r('app.color.surface_page'))
    }
    .title(this.titleText())
  }

  private titleText(): string {
    if (this.tick < 0) return t('Session', '会话');
    const s = model.world.sessions.get(this.sessionId);
    const x = s === undefined ? '' : s.title.trim();
    return x !== '' ? x : t('Session', '会话');
  }

  private subtitle(): string {
    if (this.tick < 0) return '';
    const s = model.world.sessions.get(this.sessionId);
    if (s === undefined) return '';
    return stateWord(s) + ' · ' + agentTitle(s.agent) + ' · ' + model.world.machineName(s.machineId);
  }

  private working(): boolean {
    if (this.tick < 0) return false;
    const s = model.world.sessions.get(this.sessionId);
    return s !== undefined && atWork(s);
  }

  private canSend(): boolean {
    if (this.tick < 0) return false;
    const s = model.world.sessions.get(this.sessionId);
    if (s === undefined) return true;
    return (s.createdBy === '' || s.createdBy === 'owner') && s.status !== SessionStatus.SESSION_STATUS_ARCHIVED;
  }

  private readOnlyReason(): string {
    if (this.tick < 0) return '';
    const s = model.world.sessions.get(this.sessionId);
    if (s !== undefined && s.status === SessionStatus.SESSION_STATUS_ARCHIVED) {
      return t('This conversation is archived (read-only).', '这条对话已归档（只读）。');
    }
    return t('Started by another agent (read-only).', '由其他 agent 发起（只读）。');
  }
}
