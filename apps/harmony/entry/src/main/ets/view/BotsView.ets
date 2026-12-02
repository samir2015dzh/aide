// The owner's personal agents (the other apps' Bot page): online first; each opens its conversation.

import { Client } from '../core/gen/local';
import { model, WORLD_KEY } from '../model/AppModel';
import { clientName, World } from '../model/World';
import { agoText, t } from '../model/Words';
import { BODY, Dot, openDetail, PAD, PageTitle, TINY } from './Style';

function world(tick: number): World {
  return model.world;
}

@Component
export struct BotsView {
  @StorageProp(WORLD_KEY) tick: number = 0;
  @Consume('stack') stack: NavPathStack;
  @Consume('selected') selected: string;

  build() {
    Column() {
      PageTitle({ text: t('Bots', 'Bot') })
      if (world(this.tick).personalAgents().length === 0) {
        Text(t('No personal agents yet. Connect one (Hermes, OpenClaw…) from the desktop app.',
          '还没有个人 agent。可以在桌面端连接一个（Hermes、OpenClaw 等）。'))
          .fontSize(BODY).fontColor($r('app.color.text_2')).padding(PAD).width('100%')
      }
      List() {
        ForEach(world(this.tick).personalAgents(), (c: Client) => {
          ListItem() {
            Row() {
              Dot({ on: c.online })
              Text(clientName(c)).fontSize(BODY).fontColor($r('app.color.text_1')).layoutWeight(1)
              if (!c.online) {
                Text(agoText(c.lastSeen)).fontSize(TINY).fontColor($r('app.color.text_2'))
              }
            }
            .padding({ left: PAD, right: PAD, top: 14, bottom: 14 })
            .width('100%')
            .backgroundColor($r('app.color.surface_card'))
            .onClick(() => {
              this.selected = '';
              openDetail(this.stack, 'bot:' + c.clientId);
            })
          }
        }, (c: Client) => c.grantId + ':' + c.online + ':' + clientName(c))
      }
      .divider({ strokeWidth: 1, color: $r('app.color.divider') })
      .layoutWeight(1)
    }
    .width('100%').height('100%')
    .backgroundColor($r('app.color.surface_page'))
  }
}
