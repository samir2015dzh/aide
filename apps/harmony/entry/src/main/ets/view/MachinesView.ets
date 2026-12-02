// The owner's machines (design 05-machines): online or when last seen, the sessions at work, the version, and each
// coding agent's state.

import { Machine } from '../core/gen/local';
import { AgentStatus } from '../core/gen/machine';
import { model, WORLD_KEY } from '../model/AppModel';
import { World } from '../model/World';
import { agentTitle, agoText, t } from '../model/Words';
import { BODY, CARD_RADIUS, Dot, PAD, PageTitle, SMALL, TINY } from './Style';

function world(tick: number): World {
  return model.world;
}

function agentState(a: AgentStatus): string {
  if (!a.available) return t('Not installed', '未安装');
  return a.loggedIn ? t('Signed in', '已登录') : t('Not signed in', '未登录');
}

@Component
export struct MachinesView {
  @StorageProp(WORLD_KEY) tick: number = 0;

  private line(m: Machine): string {
    if (!m.online) return t('Offline', '离线') + (m.lastSeen !== null ? ' · ' + agoText(m.lastSeen) : '');
    const n = m.status === null ? 0 : m.status.runningSessions;
    return t('Online', '在线') + (n > 0 ? t(` · ${n} at work`, ` · ${n} 个会话在干`) : '');
  }

  build() {
    Scroll() {
      Column() {
        PageTitle({ text: t('Machines', '机器') })
        if (world(this.tick).machines.length === 0) {
          Text(t('No machines yet. Install Aide on a computer and sign in with this account.',
            '还没有机器。在电脑上装 Aide，用这个账号登录即可。'))
            .fontSize(BODY).fontColor($r('app.color.text_2')).padding(PAD).width('100%')
        }
        ForEach(world(this.tick).machines, (m: Machine) => {
          Column({ space: 6 }) {
            Row() {
              Dot({ on: m.online })
              Text(m.machineName).fontSize(16).fontWeight(FontWeight.Medium).fontColor($r('app.color.text_1')).layoutWeight(1)
              Text(this.line(m)).fontSize(TINY).fontColor($r('app.color.text_2'))
            }.width('100%')
            if (m.version !== '') {
              Text('Aide ' + m.version).fontSize(SMALL).fontColor($r('app.color.text_2')).width('100%')
            }
            if (!m.online) {
              Text(t('Its sessions show as last seen and update when it is back.', '它的会话按上次看到的显示，回来后自动更新。'))
                .fontSize(SMALL).fontColor($r('app.color.text_2')).width('100%')
            }
            if (m.online && m.status !== null) {
              ForEach(m.status.agents, (a: AgentStatus) => {
                Row() {
                  Text(agentTitle(a.name)).fontSize(14).fontColor($r('app.color.text_1')).layoutWeight(1)
                  Text(agentState(a)).fontSize(14)
                    .fontColor(a.available && a.loggedIn ? $r('app.color.accent_text') : $r('app.color.text_2'))
                }.width('100%').padding({ top: 6, bottom: 6 })
              }, (a: AgentStatus) => a.name + ':' + a.available + ':' + a.loggedIn)
            }
          }
          .padding({ left: 16, right: 16, top: 14, bottom: 14 })
          .margin({ left: PAD, right: PAD, top: 8 })
          .borderRadius(CARD_RADIUS)
          .backgroundColor($r('app.color.surface_card'))
        }, (m: Machine) => m.machineId + ':' + m.online + ':' + m.version + ':' + (m.status === null ? 'none' : m.status.runningSessions + ':' + m.status.agents.map((a: AgentStatus) => a.name + (a.available ? '1' : '0') + (a.loggedIn ? '1' : '0')).join(',')))
      }.padding({ bottom: 16 })
    }
    .width('100%').height('100%').align(Alignment.Top)
    .backgroundColor($r('app.color.surface_page'))
  }
}
