// The platform the owner role runs on (core/owner.ts Platform): storage in the app's preferences, the device key in
// HUKS, the network and cryptography from their kits, and the device's name as people know it.

import { common } from '@kit.AbilityKit';
import { preferences } from '@kit.ArkData';
import { deviceInfo } from '@kit.BasicServicesKit';
import { TlsCrypto } from '../core/crypto';
import { KeyStore, Platform, Store } from '../core/owner';
import { Http, WsDialer } from '../core/relay';
import { HarmonyCrypto } from './HarmonyCrypto';
import { HuksKeyStore } from './HuksKey';
import { HarmonyHttp, HarmonyWs } from './Net';

/** The app's version (AppScope/app.json5 versionName). */
export const VERSION = '0.0.1';

class PrefsStore implements Store {
  private p: preferences.Preferences;

  constructor(p: preferences.Preferences) {
    this.p = p;
  }

  async get(key: string): Promise<Uint8Array | null> {
    const v = await this.p.get(key, new Uint8Array(0));
    return v instanceof Uint8Array && v.length > 0 ? v : null;
  }

  async set(key: string, value: Uint8Array): Promise<void> {
    await this.p.put(key, value);
    await this.p.flush();
  }

  async remove(key: string): Promise<void> {
    await this.p.delete(key);
    await this.p.flush();
  }
}

export class HarmonyPlatform implements Platform {
  private c: HarmonyCrypto = new HarmonyCrypto();
  private h: HarmonyHttp = new HarmonyHttp();
  private w: HarmonyWs = new HarmonyWs();
  private k: HuksKeyStore = new HuksKeyStore();
  private s: PrefsStore;

  private constructor(s: PrefsStore) {
    this.s = s;
  }

  static async open(context: common.Context): Promise<HarmonyPlatform> {
    const p = await preferences.getPreferences(context, 'aide');
    return new HarmonyPlatform(new PrefsStore(p));
  }

  crypto(): TlsCrypto {
    return this.c;
  }

  http(): Http {
    return this.h;
  }

  ws(): WsDialer {
    return this.w;
  }

  store(): Store {
    return this.s;
  }

  keys(): KeyStore {
    return this.k;
  }

  label(): string {
    return deviceInfo.marketName !== '' ? deviceInfo.marketName : 'HarmonyOS';
  }

  platformName(): string {
    return 'harmonyos';
  }

  version(): string {
    return VERSION;
  }
}

