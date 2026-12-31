// The app's one page: signing in until set up, then the five tabs (会话 / Bot / 派活 / 机器 / 设置). A session or a
// conversation opens over them; on a wide window (a foldable open, a tablet: 600 vp and up) beside them instead
// (design 06-foldable).

import { model, WORLD_KEY } from '../model/AppModel';
import { t } from '../model/Words';
import { BotChat } from '../view/BotChat';
import { BotsView } from '../view/BotsView';
import { LoginView } from '../view/LoginView';
import { MachinesView } from '../view/MachinesView';
import { NewTaskView } from '../view/NewTaskView';
import { SessionPage } from '../view/SessionPage';
import { SessionsView } from '../view/SessionsView';
import { SettingsView } from '../view/SettingsView';
import { keepMotion, MOTION_KEY } from '../view/Motion';
import { BODY, PAD, TINY } from '../view/Style';

keepMotion();

class Tab {
  title: string;
  icon: Resource;

  constructor(title: string, icon: Resource) {
    this.title = title;
    this.icon = icon;
  }
}

@Entry
@Component
struct Index {
  @StorageProp(WORLD_KEY) tick: number = 0;
  @Provide('stack') stack: NavPathStack = new NavPathStack();
  @Provide('tab') tab: number = 0;
  @Provide('selected') selected: string = '';
  @StorageProp(MOTION_KEY) motion: boolean = true;
  @State signingIn: boolean = false;
  @State signInError: string = '';
  private tabs: Tab[] = [
    new Tab(t('Sessions', '会话'), $r('app.media.tab_sessions')),
    new Tab(t('Bots', 'Bot'), $r('app.media.tab_bots')),
    new Tab(t('New', '派活'), $r('app.media.tab_new')),
    new Tab(t('Machines', '机器'), $r('app.media.tab_machines')),
    new Tab(t('Settings', '设置'), $r('app.media.tab_settings')),
  ];

  private async resumeSignIn(): Promise<void> {
    if (this.signingIn) return;
    this.signingIn = true;
    this.signInError = '';
    const r = await model.signIn();
    this.signingIn = false;
    this.signInError = r.error;
  }

  /** A page over the tabs, by its name: "session:<id>" or "bot:<client id>" (pushPathByName with that name). */
  @Builder
  destinations(name: string) {
    if (name.startsWith('session:')) {
      SessionPage({ sessionId: name.substring(8) })
    } else if (name.startsWith('bot:')) {
      BotChat({ clientId: name.substring(4) })
    }
  }

  @Builder
  tabBar(i: number) {
    Column({ space: 2 }) {
      Badge({ count: this.tick >= 0 && i === 0 ? model.world.needsYouCount() : 0, maxCount: 99, style: { badgeSize: 16, badgeColor: '#FFB900' } }) {
        Image(this.tabs[i].icon).width(24).height(24)
          .fillColor(this.tab === i ? $r('app.color.accent_text') : $r('app.color.text_2'))
      }
      Text(this.tabs[i].title).fontSize(10)
        .fontWeight(this.tab === i ? FontWeight.Medium : FontWeight.Normal)
        .fontColor(this.tab === i ? $r('app.color.accent_text') : $r('app.color.text_2'))
    }.width('100%').height(56).justifyContent(FlexAlign.Center)
  }

  @Builder
  main() {
    Tabs({ index: this.tab, barPosition: BarPosition.End }) {
      TabContent() { SessionsView() }.tabBar(this.tabBar(0))
      TabContent() { BotsView() }.tabBar(this.tabBar(1))
      TabContent() { NewTaskView() }.tabBar(this.tabBar(2))
      TabContent() { MachinesView() }.tabBar(this.tabBar(3))
      TabContent() { SettingsView() }.tabBar(this.tabBar(4))
    }
    .barHeight(56)
    .scrollable(false)
    .animationDuration(this.motion ? 300 : 0)
    .barBackgroundColor($r('app.color.surface_sunken'))
    .divider({ strokeWidth: 1, color: $r('app.color.divider') })
    .onChange((i: number) => { this.tab = i; })
  }

  build() {
    Column() {
      if (this.tick >= 0 && model.startFailure !== '') {
        Text(model.startFailure).fontSize(BODY).fontColor($r('app.color.error_text')).padding(PAD)
      } else if (this.tick >= 0 && !model.world.watched) {
        Column() {
          LoadingProgress().width(32).height(32)
          Text(t('Starting…', '启动中…')).fontSize(TINY).fontColor($r('app.color.text_2'))
        }.width('100%').height('100%').justifyContent(FlexAlign.Center)
      } else if (this.tick >= 0 && !model.world.status.initialized) {
        LoginView()
      } else if (this.tick >= 0 && model.world.status.signedOut) {
        Column({ space: 14 }) {
          Text(t('Signed out', '已退出登录'))
            .fontSize(BODY).fontWeight(FontWeight.Medium).fontColor($r('app.color.text_1'))
          if (model.world.status.account !== '' || model.world.status.relayUrl !== '') {
            Text((model.world.status.account !== '' ? model.world.status.account + ' · ' : '') +
              model.world.status.relayUrl.replace('https://', ''))
              .fontSize(TINY).fontColor($r('app.color.text_2'))
          }
          if (this.signInError !== '') {
            Text(this.signInError).fontSize(TINY).fontColor($r('app.color.error_text'))
          }
          Button(this.signingIn ? t('Signing in…', '登录中…') : t('Sign in', '重新登录'))
            .height(44).padding({ left: 24, right: 24 })
            .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
            .enabled(!this.signingIn)
            .onClick(() => { void this.resumeSignIn(); })
          Button(t('Use another account', '换一个账号'))
            .height(40).backgroundColor(Color.Transparent).fontColor($r('app.color.accent_text'))
            .enabled(!this.signingIn)
            .onClick(() => {
              this.stack.clear();
              this.selected = '';
              this.signInError = '';
              void model.leave();
            })
        }.width('100%').height('100%').padding(PAD).justifyContent(FlexAlign.Center)
      } else if (this.tick >= 0 && model.world.status.removed) {
        Column({ space: 16 }) {
          Text(t('This phone was removed from the account.', '这台手机已被移出账号。'))
            .fontSize(BODY).fontWeight(FontWeight.Medium).fontColor($r('app.color.text_1'))
          Text(t('Sign in again with your account to reconnect.', '重新登录你的账号即可恢复连接。'))
            .fontSize(TINY).fontColor($r('app.color.text_2'))
          Button(t('Sign in again', '重新登录'))
            .height(44).padding({ left: 24, right: 24 })
            .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
            .onClick(() => {
              this.stack.clear();
              this.selected = '';
              void model.leave();
            })
        }.width('100%').height('100%').padding(PAD).justifyContent(FlexAlign.Center)
      } else {
        Navigation(this.stack) {
          this.main()
        }
        .mode(NavigationMode.Auto)
        .navBarWidth(340)
        .minContentWidth(360)
        .hideTitleBar(true)
        .navDestination(this.destinations)
      }
    }
    .width('100%').height('100%')
    .backgroundColor($r('app.color.surface_page'))
  }
}
