// The account, the server and the connection, and this app's version.

import { model, WORLD_KEY } from '../model/AppModel';
import { World } from '../model/World';
import { t } from '../model/Words';
import { VERSION } from '../platform/HarmonyPlatform';
import { MotionSetting } from './Motion';
import { BODY, CARD_RADIUS, PAD, PageTitle, SMALL } from './Style';

function world(tick: number): World {
  return model.world;
}

@Component
export struct SettingsView {
  @StorageProp(WORLD_KEY) tick: number = 0;
  @Consume('stack') stack: NavPathStack;
  @Consume('selected') selected: string;
  @State account: string = '';

  aboutToAppear(): void {
    model.account().then((a: string) => { this.account = a; });
  }

  build() {
    Column() {
      PageTitle({ text: t('Settings', '设置') })
      Column() {
        Row() {
          Text(t('Account', '账号')).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
          Text(this.account !== '' ? this.account : world(this.tick).status.account)
            .fontSize(BODY).fontColor($r('app.color.text_2')).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }.width('100%').padding({ top: 12, bottom: 12 })
        Divider().color($r('app.color.divider'))
        Row() {
          Text(t('Server', '服务器')).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
          Text(world(this.tick).status.relayUrl.replace('https://', ''))
            .fontSize(BODY).fontColor($r('app.color.text_2')).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }.width('100%').padding({ top: 12, bottom: 12 })
        Divider().color($r('app.color.divider'))
        Row() {
          Text(t('Connection', '连接')).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
          Text(world(this.tick).status.relayConnected ? t('Connected', '已连接') : t('Connecting…', '连接中…'))
            .fontSize(BODY).fontColor($r('app.color.text_2')).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }.width('100%').padding({ top: 12, bottom: 12 })
        Divider().color($r('app.color.divider'))
        MotionSetting()
        Divider().color($r('app.color.divider'))
        Row() {
          Text(t('Version', '版本')).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
          Text(VERSION).fontSize(BODY).fontColor($r('app.color.text_2')).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
        }.width('100%').padding({ top: 12, bottom: 12 })
      }
      .padding({ left: 16, right: 16 })
      .margin({ left: PAD, right: PAD, top: 8 })
      .borderRadius(CARD_RADIUS)
      .backgroundColor($r('app.color.surface_card'))
      if (world(this.tick).status.removed) {
        Text(t('This phone was removed from the account: sign in again.',
          '这台手机已被移出账号：请重新登录。'))
          .fontSize(SMALL).fontColor($r('app.color.error_text')).padding(PAD).width('100%')
      }
      Button(world(this.tick).status.removed ? t('Sign in again', '重新登录') : t('Sign out', '退出登录'))
        .height(44).margin({ left: PAD, right: PAD, top: 16 })
        .width('calc(100% - 32vp)')
        .backgroundColor($r('app.color.surface_card'))
        .fontColor($r('app.color.error_text'))
        .border({ width: 1, color: $r('app.color.control_border') })
        .onClick(() => {
          const isRemoved = world(this.tick).status.removed;
          this.stack.clear();
          this.selected = '';
          if (isRemoved) void model.leave();
          else void model.signOut();
        })
    }
    .width('100%').height('100%')
    .backgroundColor($r('app.color.surface_page'))
  }
}
