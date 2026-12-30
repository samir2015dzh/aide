// This device's key (core/crypto.ts DeviceKey, owner.ts KeyStore), made and kept by HUKS, the system keystore:
// ECDSA P-256 over SHA-256, never exported. Its public half is exported as SPKI DER; it signs in HUKS, with DER
// signatures, as the other devices have them.

import { BusinessError } from '@kit.BasicServicesKit';
import { huks } from '@kit.UniversalKeystoreKit';
import { DeviceKey } from '../core/crypto';
import { KeyStore } from '../core/owner';

const ALIAS = 'aide-device-key';
const HUKS_ITEM_NOT_EXIST = 12000011;

function param(tag: huks.HuksTag, value: number): huks.HuksParam {
  const p: huks.HuksParam = { tag: tag, value: value };
  return p;
}

function keyProperties(purpose: number): huks.HuksParam[] {
  return [
    param(huks.HuksTag.HUKS_TAG_ALGORITHM, huks.HuksKeyAlg.HUKS_ALG_ECC),
    param(huks.HuksTag.HUKS_TAG_KEY_SIZE, huks.HuksKeySize.HUKS_ECC_KEY_SIZE_256),
    param(huks.HuksTag.HUKS_TAG_PURPOSE, purpose),
    param(huks.HuksTag.HUKS_TAG_DIGEST, huks.HuksKeyDigest.HUKS_DIGEST_SHA256),
  ];
}

function options(props: huks.HuksParam[], data: Uint8Array | null): huks.HuksOptions {
  const o: huks.HuksOptions = { properties: props };
  if (data !== null) o.inData = data;
  return o;
}

class HuksDeviceKey implements DeviceKey {
  private pub: Uint8Array;

  constructor(pub: Uint8Array) {
    this.pub = pub;
  }

  spki(): Uint8Array {
    return this.pub;
  }

  async sign(message: Uint8Array): Promise<Uint8Array> {
    const props = keyProperties(huks.HuksKeyPurpose.HUKS_KEY_PURPOSE_SIGN);
    const s = await huks.initSession(ALIAS, options(props, null));
    try {
      const r = await huks.finishSession(s.handle, options(props, message));
      if (r.outData === undefined) throw new Error('the keystore did not sign');
      return r.outData;
    } catch (e) {
      await huks.abortSession(s.handle, options([], null)).catch(() => {});
      throw e instanceof Error ? e : new Error('the keystore did not sign');
    }
  }
}

export class HuksKeyStore implements KeyStore {
  private async exported(): Promise<DeviceKey> {
    const r = await huks.exportKeyItem(ALIAS, options([], null));
    if (r.outData === undefined) throw new Error('the keystore gave no public key');
    return new HuksDeviceKey(r.outData);
  }

  async load(): Promise<DeviceKey | null> {
    let have = false;
    try {
      have = await huks.isKeyItemExist(ALIAS, options([], null));
    } catch (e) {
      const be = e as BusinessError;
      if (be !== undefined && be !== null && be.code === HUKS_ITEM_NOT_EXIST) {
        have = false;
      } else {
        throw e instanceof Error ? e : new Error('keystore unavailable');
      }
    }
    return have ? this.exported() : null;
  }

  async create(): Promise<DeviceKey> {
    const purpose = huks.HuksKeyPurpose.HUKS_KEY_PURPOSE_SIGN | huks.HuksKeyPurpose.HUKS_KEY_PURPOSE_VERIFY;
    await huks.generateKeyItem(ALIAS, options(keyProperties(purpose), null));
    return this.exported();
  }

  async remove(): Promise<void> {
    try {
      await huks.deleteKeyItem(ALIAS, options([], null));
    } catch (e) {
      // gone already
    }
  }
}
