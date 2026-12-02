// Logging this phone in (design 01-login): the server, the account and password; a new server's setup code too.

import { model } from '../model/AppModel';
import { t } from '../model/Words';
import { BODY, PAD, RADIUS, SMALL, TINY, TITLE } from './Style';

@Component
export struct LoginView {
  @State server: string = '';
  @State account: string = '';
  @State password: string = '';
  @State setupCode: string = '';
  @State busy: boolean = false;
  @State failure: string = '';

  @Builder
  label(text: string) {
    Text(text).fontSize(SMALL).fontWeight(FontWeight.Medium).fontColor($r('app.color.text_2')).width('100%')
  }

  async go(): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    this.failure = '';
    this.failure = await model.logIn(this.server, this.account, this.password, this.setupCode);
    this.busy = false;
  }

  build() {
    Scroll() {
      Column({ space: 12 }) {
        Text(t('Sign in to Aide', '登录 Aide'))
          .fontSize(TITLE).fontWeight(FontWeight.Medium).fontColor($r('app.color.text_1'))
          .width('100%').margin({ top: 40, bottom: 8 })
        this.label(t('Server', '服务器'))
        TextInput({ placeholder: 'aide.example.com', text: this.server })
          .type(InputType.URL).height(44).borderRadius(RADIUS)
          .onChange((v: string) => { this.server = v; })
        this.label(t('Account', '账号'))
        TextInput({ text: this.account })
          .height(44).borderRadius(RADIUS)
          .onChange((v: string) => { this.account = v; })
        this.label(t('Password', '密码'))
        TextInput({ text: this.password })
          .type(InputType.Password).height(44).borderRadius(RADIUS)
          .onChange((v: string) => { this.password = v; })
        Text(t('First time on a new server? Its setup code:', '新服务器第一次用？填服务器给的设置码：'))
          .fontSize(TINY).fontColor($r('app.color.text_2')).width('100%')
        TextInput({ placeholder: t('Setup code (optional)', '设置码（可不填）'), text: this.setupCode })
          .height(44).borderRadius(RADIUS)
          .onChange((v: string) => { this.setupCode = v; })
        if (this.failure !== '') {
          Text(this.failure).fontSize(SMALL).fontColor($r('app.color.error_text')).width('100%')
        }
        Button(this.busy ? t('Signing in…', '登录中…') : t('Sign in', '登录'))
          .width('100%').height(44).fontSize(BODY)
          .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
          .enabled(!this.busy && this.server.trim() !== '' && this.account.trim() !== '' && this.password !== '')
          .onClick(() => { void this.go(); })
        Text(t('This phone signs in with its own key, kept in the system keystore; it never leaves the phone.',
          '这台设备会用自己的密钥登录；密钥存在系统的关键资产里，不出设备。'))
          .fontSize(TINY).fontColor($r('app.color.text_2')).width('100%')
      }
      .padding({ left: PAD + 8, right: PAD + 8, bottom: 24 })
      .constraintSize({ maxWidth: 480 })
    }
    .width('100%').height('100%')
    .backgroundColor($r('app.color.surface_page'))
    .align(Alignment.Top)
  }
}
