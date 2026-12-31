// The conversation with a personal agent (design 04-bot-chat): its direct room on a host machine; each of the owner's
// messages says what became of it; one that did not get through can be sent again in its place or, reaching nobody,
// taken back (工单 #233).

import { promptAction } from '@kit.ArkUI';
import { util } from '@kit.ArkTS';
import { Client } from '../core/gen/local';
import { Room, RoomDelivery, RoomMessage, RoomMode } from '../core/gen/machine';
import { model, SendKey, WORLD_KEY } from '../model/AppModel';
import { clientName, deliveryWords, mine, reachedNobody, resendable, Words2 } from '../model/World';
import { t } from '../model/Words';
import { MOTION_KEY, rise } from './Motion';
import { BODY, CARD_RADIUS, PAD, SMALL, TINY } from './Style';

function deliveryKey(d: RoomDelivery): string {
  return d.botKey + ':' + d.state + ':' + (d.reminded ? '1' : '0') + ':' + (d.untaken ? '1' : '0') + ':' + d.reason;
}

@Component
export struct BotChat {
  clientId: string = '';
  @StorageProp(WORLD_KEY) @Watch('onWorldChange') tick: number = 0;
  @StorageProp(MOTION_KEY) motion: boolean = true;
  @State room: Room | null = null;
  @State messages: RoomMessage[] = [];
  @State text: string = '';
  @State light: boolean = false;
  @State busy: boolean = false;
  @State failure: string = '';
  private timer: number = -1;
  private disappeared: boolean = false;
  private opening: boolean = false;
  private deleting: boolean = false;
  private mutVer: number = 0;
  private atBottom: boolean = true;
  private initialScroll: boolean = true;
  private sendKey: SendKey = new SendKey();
  private resendKeys: Map<string, string> = new Map<string, string>();
  private scroller: Scroller = new Scroller();

  private client(): Client | null {
    if (this.tick < 0) return null;
    for (const c of model.world.clients) if (c.clientId === this.clientId && !c.revoked) return c;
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
    this.disappeared = false;
    if (!model.isPaused()) void this.open();
  }

  aboutToDisappear(): void {
    this.disappeared = true;
    this.clearTimer();
  }

  private clearTimer(): void {
    if (this.timer >= 0) {
      clearTimeout(this.timer);
      this.timer = -1;
    }
  }

  onWorldChange(): void {
    if (this.disappeared) return;
    if (model.isPaused()) {
      this.clearTimer();
      return;
    }
    if (this.room === null) {
      if (!this.opening && this.timer < 0) void this.open();
    } else if (this.timer < 0) {
      void this.refresh();
    }
  }

  private async open(): Promise<void> {
    if (this.opening || this.disappeared || model.isPaused()) return;
    this.opening = true;
    this.clearTimer();
    const r = await model.openDirectRoom(this.clientId);
    this.opening = false;
    if (this.disappeared) return;
    if (!r.ok()) {
      this.failure = r.error;
      if (!model.isPaused()) {
        this.timer = setTimeout(() => {
          this.timer = -1;
          void this.open();
        }, 5000);
      }
      return;
    }
    this.failure = '';
    this.room = r.room;
    if (r.room !== null) this.light = r.room.mode === RoomMode.ROOM_MODE_LIGHT;
    await this.refresh();
  }

  /** The messages again, then every 3 s while the page is open (a reply shows within a few seconds). */
  private async refresh(): Promise<void> {
    if (this.disappeared || model.isPaused()) return;
    const room = this.room;
    if (room === null) return;
    this.clearTimer();
    const ver = this.mutVer;
    const r = await model.roomMessages(room);
    if (this.disappeared) return;
    if (r.ok() && this.mutVer === ver) {
      this.messages = r.messages;
      if (this.initialScroll || this.atBottom) {
        this.initialScroll = false;
        this.scroller.scrollEdge(Edge.Bottom);
      }
    }
    if (!this.disappeared && !model.isPaused()) {
      this.clearTimer();
      this.timer = setTimeout(() => {
        this.timer = -1;
        void this.refresh();
      }, 3000);
    }
  }

  private async send(text: string, light: boolean, resendOf: string): Promise<void> {
    const room = this.room;
    if (room === null || this.busy || this.disappeared) return;
    this.busy = true;
    this.mutVer++;
    let key = '';
    if (resendOf === '') {
      key = this.sendKey.of(text);
    } else {
      const existing = this.resendKeys.get(resendOf);
      if (existing !== undefined) {
        key = existing;
      } else {
        key = util.generateRandomUUID();
        this.resendKeys.set(resendOf, key);
      }
    }
    const r = await model.post(room, text, light, resendOf, key);
    this.busy = false;
    if (this.disappeared) return;
    this.failure = r.error;
    if (r.ok()) {
      this.mutVer++;
      if (resendOf !== '') this.resendKeys.delete(resendOf);
      if (resendOf === '') {
        this.text = '';
        this.sendKey.taken();
      }
      this.atBottom = true;
      const ver = this.mutVer;
      const m = await model.roomMessages(room);
      if (!this.disappeared && m.ok() && this.mutVer === ver) {
        this.messages = m.messages;
        this.scroller.scrollEdge(Edge.Bottom);
      }
    }
  }

  private async remove(m: RoomMessage): Promise<void> {
    const room = this.room;
    if (room === null || this.busy || this.deleting) return;
    this.deleting = true;
    let confirmed = false;
    try {
      const res = await promptAction.showDialog({
        title: t('Delete this message?', '删除这条消息？'),
        message: t('Nobody got it; it goes from this conversation.', '谁都没收到它；删除后从这段对话里拿掉。'),
        buttons: [{ text: t('Cancel', '取消'), color: '#605E5C' }, { text: t('Delete', '删除'), color: '#C50F1F' }],
      });
      confirmed = res.index === 1;
    } catch (e) {
      this.deleting = false;
      return; // dialog dismissed
    }
    if (!confirmed || this.disappeared) {
      this.deleting = false;
      return;
    }
    this.busy = true;
    this.mutVer++;
    const r = await model.deleteMessage(room, m.messageId);
    this.busy = false;
    this.deleting = false;
    if (this.disappeared) return;
    this.failure = r.error;
    if (r.ok()) {
      this.mutVer++;
      this.messages = this.messages.filter((x: RoomMessage) => x.messageId !== m.messageId);
    }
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
        }, (d: RoomDelivery) => deliveryKey(d))
        if (resendable(m) || reachedNobody(m)) {
          Row({ space: 16 }) {
            Blank()
            if (resendable(m)) {
              Text(t('Send again', '重发')).fontSize(SMALL).fontColor($r('app.color.accent_text'))
                .onClick(() => { if (!this.busy) void this.send(m.text, m.lightChat, m.messageId); })
            }
            if (reachedNobody(m)) {
              Text(t('Delete message', '删除消息')).fontSize(SMALL).fontColor($r('app.color.error_text'))
                .onClick(() => { if (!this.busy) void this.remove(m); })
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
            }, (m: RoomMessage) => m.messageId + ':' + m.deliveries.map((d: RoomDelivery) => deliveryKey(d)).join('|'))
          }.padding(PAD)
        }
        .layoutWeight(1).align(Alignment.Top)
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
            .enabled(!this.busy)
            .onChange((v: string) => { this.text = v; })
          Button('↑').width(40).height(40).fontSize(18).type(ButtonType.Circle)
            .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
            .enabled(!this.busy && this.room !== null && this.mailable() && this.text.trim() !== '')
            .onClick(() => { void this.send(this.text.trim(), this.light, ''); })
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
