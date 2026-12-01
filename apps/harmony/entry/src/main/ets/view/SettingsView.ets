// The account, the server and the connection, and this app's version.

import { model, WORLD_KEY } from '../model/AppModel';
import { World } from '../model/World';
import { t } from '../model/Words';
import { VERSION } from '../platform/HarmonyPlatform';
import { BODY, CARD_RADIUS, PAD, PageTitle, SMALL } from './Style';

function world(tick: number): World {
  return model.world;
}

@Component
export struct SettingsView {
  @StorageProp(WORLD_KEY) tick: number = 0;
  @State account: string = '';

  aboutToAppear(): void {
    model.account().then((a: string) => { this.account = a; });
  }

  @Builder
  line(k: string, v: string) {
    Row() {
      Text(k).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
      Text(v).fontSize(BODY).fontColor($r('app.color.text_2')).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
    }.width('100%').padding({ top: 12, bottom: 12 })
  }

  build() {
    Column() {
      PageTitle({ text: t('Settings', '设置') })
      Column() {
        this.line(t('Account', '账号'), this.account !== '' ? this.account : world(this.tick).status.account)
        Divider().color($r('app.color.divider'))
        this.line(t('Server', '服务器'), world(this.tick).status.relayUrl.replace('https://', ''))
        Divider().color($r('app.color.divider'))
        this.line(t('Connection', '连接'), world(this.tick).status.relayConnected ? t('Connected', '已连接') : t('Connecting…', '连接中…'))
        Divider().color($r('app.color.divider'))
        this.line(t('Version', '版本'), VERSION)
      }
      .padding({ left: 16, right: 16 })
      .margin({ left: PAD, right: PAD, top: 8 })
      .borderRadius(CARD_RADIUS)
      .backgroundColor($r('app.color.surface_card'))
      if (world(this.tick).status.removed) {
        Text(t('This phone was removed from the account: sign in again from a trusted device.',
          '这台手机已被移出账号：请在受信设备上重新登录。'))
          .fontSize(SMALL).fontColor($r('app.color.error_text')).padding(PAD).width('100%')
      }
    }
    .width('100%').height('100%')
    .backgroundColor($r('app.color.surface_page'))
  }
}
