// The conversation with a personal agent (design 04-bot-chat): its direct room on a host machine; each of the owner's
// messages says what became of it; one that did not get through can be sent again in its place or, reaching nobody,
// taken back (工单 #233).

import { promptAction } from '@kit.ArkUI';
import { Client } from '../core/gen/local';
import { Room, RoomDelivery, RoomMessage } from '../core/gen/machine';
import { model } from '../model/AppModel';
import { clientName, deliveryWords, mine, reachedNobody, resendable, Words2 } from '../model/World';
import { t } from '../model/Words';
import { BODY, CARD_RADIUS, PAD, SMALL, TINY } from './Style';

@Component
export struct BotChat {
  clientId: string = '';
  @State room: Room | null = null;
  @State messages: RoomMessage[] = [];
  @State text: string = '';
  @State light: boolean = false;
  @State busy: boolean = false;
  @State failure: string = '';
  private timer: number = -1;
  private scroller: Scroller = new Scroller();

  private client(): Client | null {
    for (const c of model.world.clients) if (c.clientId === this.clientId) return c;
    return null;
  }

  private name(): string {
    const c = this.client();
    return c === null ? this.clientId : clientName(c);
  }

  private mailable(): boolean {
    const c = this.client();
    return c === null || c.mailable === null || c.mailable;
  }

  aboutToAppear(): void {
    void this.open();
  }

  aboutToDisappear(): void {
    if (this.timer >= 0) clearTimeout(this.timer);
    this.timer = -1;
  }

  private async open(): Promise<void> {
    const r = await model.openDirectRoom(this.clientId);
    if (!r.ok()) {
      this.failure = r.error;
      return;
    }
    this.room = r.room;
    await this.refresh();
  }

  /** The messages again, then every 3 s while the page is open (a reply shows within a few seconds). */
  private async refresh(): Promise<void> {
    const room = this.room;
    if (room === null) return;
    const r = await model.roomMessages(room);
    if (r.ok()) {
      this.messages = r.messages;
      this.scroller.scrollEdge(Edge.Bottom);
    }
    this.timer = setTimeout(() => { void this.refresh(); }, 3000);
  }

  private async send(text: string, resendOf: string): Promise<void> {
    const room = this.room;
    if (room === null) return;
    this.busy = true;
    const r = await model.post(room, text, this.light, resendOf);
    this.busy = false;
    this.failure = r.error;
    if (r.ok()) {
      if (resendOf === '') this.text = '';
      const m = await model.roomMessages(room);
      if (m.ok()) this.messages = m.messages;
    }
  }

  private async remove(m: RoomMessage): Promise<void> {
    const room = this.room;
    if (room === null) return;
    const res = await promptAction.showDialog({
      title: t('Delete this message?', '删除这条消息？'),
      message: t('Nobody got it; it goes from this conversation.', '谁都没收到它；删除后从这段对话里拿掉。'),
      buttons: [{ text: t('Cancel', '取消'), color: '#605E5C' }, { text: t('Delete', '删除'), color: '#C50F1F' }],
    });
    if (res.index !== 1) return;
    const r = await model.deleteMessage(room, m.messageId);
    this.failure = r.error;
    if (r.ok()) this.messages = this.messages.filter((x: RoomMessage) => x.messageId !== m.messageId);
  }

  @Builder
  message(m: RoomMessage) {
    if (mine(m)) {
      Column({ space: 4 }) {
        Row() {
          Blank()
          Text(m.text).fontSize(BODY)
            .fontColor(reachedNobody(m) ? $r('app.color.text_1') : $r('app.color.text_on_accent'))
            .padding({ left: 12, right: 12, top: 8, bottom: 8 })
            .backgroundColor(reachedNobody(m) ? $r('app.color.error_subtle') : $r('app.color.accent'))
            .border({ width: reachedNobody(m) ? 1 : 0, color: $r('app.color.error') })
            .borderRadius(CARD_RADIUS)
            .constraintSize({ maxWidth: '80%' })
        }.width('100%')
        ForEach(m.deliveries, (d: RoomDelivery) => {
          Text(this.words(d).text).fontSize(TINY)
            .fontColor(this.words(d).bad ? $r('app.color.error_text') : $r('app.color.text_2'))
            .width('100%').textAlign(TextAlign.End)
        }, (d: RoomDelivery) => d.botKey + ':' + d.state)
        if (resendable(m) || reachedNobody(m)) {
          Row({ space: 16 }) {
            Blank()
            if (resendable(m)) {
              Text(t('Send again', '重发')).fontSize(SMALL).fontColor($r('app.color.accent_text'))
                .onClick(() => { if (!this.busy) void this.send(m.text, m.messageId); })
            }
            if (reachedNobody(m)) {
              Text(t('Delete message', '删除消息')).fontSize(SMALL).fontColor($r('app.color.error_text'))
                .onClick(() => { void this.remove(m); })
            }
          }.width('100%')
        }
      }
    } else {
      Column({ space: 2 }) {
        Text(m.fromName !== '' ? m.fromName : this.name()).fontSize(TINY).fontColor($r('app.color.text_2')).width('100%')
        Text(m.text).fontSize(BODY).fontColor($r('app.color.text_1')).width('100%').copyOption(CopyOptions.LocalDevice)
      }
    }
  }

  private words(d: RoomDelivery): Words2 {
    return deliveryWords(d, this.name());
  }

  build() {
    NavDestination() {
      Column() {
        Scroll(this.scroller) {
          Column({ space: 12 }) {
            ForEach(this.messages, (m: RoomMessage) => {
              this.message(m)
            }, (m: RoomMessage) => m.messageId + ':' + m.deliveries.map((d: RoomDelivery) => d.state).join(','))
          }.padding(PAD)
        }.layoutWeight(1).align(Alignment.Top)
        if (this.failure !== '') {
          Text(this.failure).fontSize(SMALL).fontColor($r('app.color.error_text')).width('100%').padding({ left: PAD, right: PAD })
        }
        if (!this.mailable()) {
          Text(t(`${this.name()} can't take messages yet (its inbox isn't set up).`, `${this.name()} 还收不了消息（它的收件箱还没开通）。`))
            .fontSize(SMALL).fontColor($r('app.color.caution_text')).width('100%').padding({ left: PAD, right: PAD })
        }
        Row({ space: 8 }) {
          Text(t('Light', '轻聊')).fontSize(TINY).fontWeight(FontWeight.Medium)
            .padding({ left: 8, right: 8, top: 6, bottom: 6 }).borderRadius(14)
            .fontColor(this.light ? $r('app.color.accent_on_subtle') : $r('app.color.text_2'))
            .backgroundColor(this.light ? $r('app.color.accent_subtle') : Color.Transparent)
            .onClick(() => { this.light = !this.light; })
          TextArea({ placeholder: this.light ? t(`Quick chat with ${this.name()}…`, `和 ${this.name()} 轻聊一句…`)
            : t(`Message ${this.name()}`, `给 ${this.name()} 发消息`), text: this.text })
            .layoutWeight(1).constraintSize({ minHeight: 40, maxHeight: 140 })
            .onChange((v: string) => { this.text = v; })
          Button('↑').width(40).height(40).fontSize(18).type(ButtonType.Circle)
            .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
            .enabled(!this.busy && this.room !== null && this.mailable() && this.text.trim() !== '')
            .onClick(() => { void this.send(this.text.trim(), ''); })
        }
        .padding({ left: 12, right: 12, top: 8, bottom: 10 })
        .border({ width: { top: 1 }, color: $r('app.color.divider') })
      }
      .width('100%').height('100%')
      .backgroundColor($r('app.color.surface_page'))
    }
    .title(this.name())
  }
}
