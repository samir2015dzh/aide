// The app's one ability: starts the owner role, shows the pages, and follows the world only while in front (the
// system suspends an app in the background; the relay connection is kept for a quick return).

import { AbilityConstant, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { model } from '../model/AppModel';

export default class EntryAbility extends UIAbility {
  onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    void model.start(this.context);
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    // Not immersive: the system keeps the pages below the status bar and its cut-out, above the gesture bar
    // (design/232-harmony, 规则 1).
    windowStage.loadContent('pages/Index', () => {});
  }

  onForeground(): void {
    model.resume();
  }

  onBackground(): void {
    model.pause();
  }

  onDestroy(): void {
    model.close();
  }
}
