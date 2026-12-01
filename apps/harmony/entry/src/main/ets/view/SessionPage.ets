// A session's page (design 03-session): its conversation as it comes, the question waiting answered in place,
// the owner's next message, and interrupting it. Opening it tells the machine the owner saw it.

import { promptAction } from '@kit.ArkUI';
import { Streaming } from '../core/owner';
import { Answer, Question, QuestionItem, QuestionOption, SessionEvent } from '../core/gen/session';
import { model, WORLD_KEY } from '../model/AppModel';
import { AGENT, Item, MINE, NOTE, Timeline, TOOL } from '../model/Timeline';
import { agentTitle, stateWord, t } from '../model/Words';
import { atWork } from '../model/World';
import { BODY, CARD_RADIUS, PAD, RADIUS, SMALL, TINY } from './Style';

/** The owner's choice for one item of a question. */
class Choice {
  selected: string[] = [];
  text: string = '';
}

@Component
export struct SessionPage {
  sessionId: string = '';
  @StorageProp(WORLD_KEY) tick: number = 0;
  @State items: Item[] = [];
  @State question: Question | null = null;
  @State picks: Choice[] = [];
  @State text: string = '';
  @State busy: boolean = false;
  @State failure: string = '';
  private timeline: Timeline = new Timeline();
  private stream: Streaming | null = null;
  private scroller: Scroller = new Scroller();

  aboutToAppear(): void {
    void model.markSeen(this.sessionId);
    this.follow();
  }

  aboutToDisappear(): void {
    if (this.stream !== null) this.stream.cancel();
    this.stream = null;
  }

  /** Follows the events, starting again from the last one seen when the stream ends. */
  private follow(): void {
    const s = model.events(this.sessionId, this.timeline.lastSeq, (e: SessionEvent) => {
      this.timeline.add(e);
      this.items = this.timeline.items.slice();
      if (this.question !== this.timeline.question) {
        this.question = this.timeline.question;
        this.picks = this.question === null ? [] : this.question.items.map(() => new Choice());
      }
      this.scroller.scrollEdge(Edge.Bottom);
    });
    this.stream = s;
    if (s === null) return;
    s.done.then(() => {}, () => {}).finally(() => {
      if (this.stream === s) {
        setTimeout(() => {
          if (this.stream === s) this.follow();
        }, 2000);
      }
    });
  }

  private async send(): Promise<void> {
    const text = this.text.trim();
    if (text === '') return;
    this.busy = true;
    const r = await model.send(this.sessionId, text);
    this.busy = false;
    if (r.ok()) this.text = '';
    this.failure = r.error;
  }

  private async interrupt(): Promise<void> {
    const r = await model.interrupt(this.sessionId);
    if (!r.ok()) promptAction.showToast({ message: r.error });
  }

  private async answer(decline: boolean): Promise<void> {
    const q = this.question;
    if (q === null) return;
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

  private toggle(i: number, label: string, multi: boolean): void {
    const p = this.picks[i];
    const n = new Choice();
    n.text = p.text;
    if (multi) n.selected = p.selected.indexOf(label) >= 0 ? p.selected.filter((x: string) => x !== label) : p.selected.concat([label]);
    else n.selected = [label];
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
        if (it.result !== '' || it.bad) {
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

  @Builder
  questionCard(q: Question) {
    Column({ space: 6 }) {
      Text(t('Waiting for your answer', '在等你回答')).fontSize(TINY).fontWeight(FontWeight.Medium).fontColor($r('app.color.caution_text'))
      ForEach(q.items, (item: QuestionItem, i: number) => {
        Column({ space: 4 }) {
          Text(item.text !== '' ? item.text : item.header).fontSize(BODY).fontColor($r('app.color.text_1')).width('100%')
          ForEach(item.options, (o: QuestionOption) => {
            Row({ space: 10 }) {
              if (item.multiSelect) {
                Checkbox().select(this.picks.length > i && this.picks[i].selected.indexOf(o.label) >= 0)
                  .onChange(() => { this.toggle(i, o.label, true); })
              } else {
                Radio({ value: o.label, group: q.questionId + item.id })
                  .checked(this.picks.length > i && this.picks[i].selected.indexOf(o.label) >= 0)
                  .onChange((on: boolean) => { if (on) this.toggle(i, o.label, false); })
              }
              Text(o.label).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
            }.width('100%').padding({ top: 4, bottom: 4 })
          }, (o: QuestionOption) => o.label)
          if (item.allowOther || item.options.length === 0) {
            TextInput({ placeholder: t('Your answer', '你的回答'), text: this.picks.length > i ? this.picks[i].text : '' })
              .type(item.secret ? InputType.Password : InputType.Normal)
              .onChange((v: string) => {
                const all = this.picks.slice();
                const n = new Choice();
                n.selected = all[i].selected;
                n.text = v;
                all[i] = n;
                this.picks = all;
              })
          }
        }
      }, (item: QuestionItem) => item.id)
      Row() {
        Button(t('Don\'t answer', '不回答')).backgroundColor(Color.Transparent).fontColor($r('app.color.accent_text'))
          .enabled(!this.busy).onClick(() => { void this.answer(true); })
        Blank()
        Button(t('Answer', '回答')).backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
          .enabled(!this.busy).onClick(() => { void this.answer(false); })
      }.width('100%').margin({ top: 6 })
    }
    .padding({ left: 16, right: 16, top: 14, bottom: 14 })
    .borderRadius(CARD_RADIUS)
    .backgroundColor($r('app.color.surface_card'))
    .shadow({ radius: 8, color: '#1A000000', offsetY: 2 })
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
          }
        }.width('100%').padding({ left: PAD, right: PAD, bottom: 4 })
        Scroll(this.scroller) {
          Column({ space: 12 }) {
            ForEach(this.items, (it: Item) => {
              this.bubble(it)
            }, (it: Item) => it.id)
            if (this.question !== null) {
              this.questionCard(this.question)
            }
          }.padding({ left: PAD, right: PAD, top: 12, bottom: 12 })
        }
        .layoutWeight(1).align(Alignment.Top).edgeEffect(EdgeEffect.Spring)
        if (this.failure !== '') {
          Text(this.failure).fontSize(SMALL).fontColor($r('app.color.error_text')).width('100%').padding({ left: PAD, right: PAD })
        }
        Row({ space: 8 }) {
          TextArea({ placeholder: t('Message', '发消息'), text: this.text })
            .layoutWeight(1).constraintSize({ minHeight: 40, maxHeight: 140 })
            .onChange((v: string) => { this.text = v; })
          Button('↑').width(40).height(40).fontSize(18).type(ButtonType.Circle)
            .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
            .enabled(!this.busy && this.text.trim() !== '')
            .onClick(() => { void this.send(); })
        }
        .padding({ left: 12, right: 12, top: 8, bottom: 10 })
        .border({ width: { top: 1 }, color: $r('app.color.divider') })
      }
      .width('100%').height('100%')
      .backgroundColor($r('app.color.surface_page'))
    }
    .title(this.titleText())
  }

  private titleText(): string {
    const s = model.world.sessions.get(this.sessionId);
    const x = s === undefined || this.tick < 0 ? '' : s.title.trim();
    return x !== '' ? x : t('Session', '会话');
  }

  private subtitle(): string {
    const s = model.world.sessions.get(this.sessionId);
    if (s === undefined || this.tick < 0) return '';
    return stateWord(s) + ' · ' + agentTitle(s.agent) + ' · ' + model.world.machineName(s.machineId);
  }

  private working(): boolean {
    const s = model.world.sessions.get(this.sessionId);
    return s !== undefined && this.tick >= 0 && atWork(s);
  }
}
