// How what comes and goes on a page does so: a little up as it fades in, and out the same way. One switch in Settings
// turns it off; it is on until then, as no app is told of the system's own setting for less motion.

import { t } from '../model/Words';
import { BODY, SMALL } from './Style';

export const MOTION_KEY = 'motion';

/** The switch is kept with the app's data; called once, before the first page draws. */
export function keepMotion(): void {
  PersistentStorage.persistProp<boolean>(MOTION_KEY, true);
}

/** For .transition(): of a question, a line that says what went wrong, a button that comes with a turn. */
export function rise(on: boolean): TransitionEffect {
  if (!on) return TransitionEffect.IDENTITY;
  return TransitionEffect.OPACITY.combine(TransitionEffect.translate({ y: 12 }))
    .animation({ duration: 220, curve: Curve.FastOutSlowIn });
}

/** Its row in Settings. */
@Component
export struct MotionSetting {
  @StorageLink(MOTION_KEY) motion: boolean = true;

  build() {
    Row({ space: 12 }) {
      Column({ space: 2 }) {
        Text(t('Motion', '动态效果')).fontSize(BODY).fontColor($r('app.color.text_1'))
        Text(t('Off, pages and buttons change at once.', '关闭后，页面和按钮直接切换。')).fontSize(SMALL).fontColor($r('app.color.text_2'))
      }.layoutWeight(1).alignItems(HorizontalAlign.Start)
      Toggle({ type: ToggleType.Switch, isOn: this.motion })
        .selectedColor($r('app.color.accent'))
        .accessibilityText(t('Motion', '动态效果'))
        .onChange((on: boolean) => { this.motion = on; })
    }.width('100%').padding({ top: 12, bottom: 12 })
  }
}
