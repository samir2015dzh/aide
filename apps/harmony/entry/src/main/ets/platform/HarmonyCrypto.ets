// The cryptography the owner role needs (core/crypto.ts TlsCrypto), from HarmonyOS's Crypto Architecture Kit:
// SHA-256, ECDSA P-256 verification (DER signatures), random bytes, X25519, HMAC-SHA256, AES-128-GCM.
// Keys cross as the core has them: public keys as SPKI DER, X25519 public keys as their 32 raw bytes.

import { cryptoFramework } from '@kit.CryptoArchitectureKit';
import { KeyShare, TlsCrypto } from '../core/crypto';

/** The 12 bytes before an X25519 key's 32 in its SPKI DER (RFC 8410). */
const X25519_SPKI_HEAD: number[] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00];

function blob(b: Uint8Array): cryptoFramework.DataBlob {
  const d: cryptoFramework.DataBlob = { data: b };
  return d;
}

function join(a: Uint8Array, b: Uint8Array): Uint8Array {
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}

class X25519Share implements KeyShare {
  private pair: cryptoFramework.KeyPair;

  constructor(pair: cryptoFramework.KeyPair) {
    this.pair = pair;
  }

  publicKey(): Uint8Array {
    const spki = this.pair.pubKey.getEncoded().data;
    return spki.subarray(spki.length - 32);
  }

  async shared(peer: Uint8Array): Promise<Uint8Array> {
    const spki = new Uint8Array(X25519_SPKI_HEAD.length + 32);
    spki.set(X25519_SPKI_HEAD, 0);
    spki.set(peer, X25519_SPKI_HEAD.length);
    const gen = cryptoFramework.createAsyKeyGenerator('X25519');
    const theirs = await gen.convertKey(blob(spki), null);
    const ka = cryptoFramework.createKeyAgreement('X25519');
    const secret = await ka.generateSecret(this.pair.priKey, theirs.pubKey);
    return secret.data;
  }
}

export class HarmonyCrypto implements TlsCrypto {
  async sha256(data: Uint8Array): Promise<Uint8Array> {
    const md = cryptoFramework.createMd('SHA256');
    if (data.length > 0) await md.update(blob(data));
    return (await md.digest()).data;
  }

  async verifyP256(spki: Uint8Array, message: Uint8Array, sig: Uint8Array): Promise<boolean> {
    try {
      const gen = cryptoFramework.createAsyKeyGenerator('ECC256');
      const pair = await gen.convertKey(blob(spki), null);
      const v = cryptoFramework.createVerify('ECC256|SHA256');
      await v.init(pair.pubKey);
      return await v.verify(blob(message), blob(sig));
    } catch (e) {
      return false; // a key or signature that does not parse verifies nothing
    }
  }

  random(n: number): Uint8Array {
    return cryptoFramework.createRandom().generateRandomSync(n).data;
  }

  async x25519(): Promise<KeyShare> {
    const pair = await cryptoFramework.createAsyKeyGenerator('X25519').generateKeyPair();
    return new X25519Share(pair);
  }

  async hmacSha256(key: Uint8Array, data: Uint8Array): Promise<Uint8Array> {
    const k = await cryptoFramework.createSymKeyGenerator('HMAC').convertKey(blob(key));
    const mac = cryptoFramework.createMac('SHA256');
    await mac.init(k);
    if (data.length > 0) await mac.update(blob(data));
    return (await mac.doFinal()).data;
  }

  private async gcm(mode: cryptoFramework.CryptoMode, key: Uint8Array, nonce: Uint8Array, aad: Uint8Array,
    tag: Uint8Array, input: Uint8Array): Promise<Uint8Array> {
    const k = await cryptoFramework.createSymKeyGenerator('AES128').convertKey(blob(key));
    const spec: cryptoFramework.GcmParamsSpec = { iv: blob(nonce), aad: blob(aad), authTag: blob(tag), algName: 'GcmParamsSpec' };
    const c = cryptoFramework.createCipher('AES128|GCM|NoPadding');
    await c.init(mode, k, spec);
    let out = new Uint8Array(0);
    if (input.length > 0) out = (await c.update(blob(input))).data;
    const fin = await c.doFinal(null);
    return fin === null ? out : join(out, fin.data);
  }

  /** The ciphertext, then its 16-byte tag (doFinal gives the tag when encrypting). */
  aesGcmSeal(key: Uint8Array, nonce: Uint8Array, aad: Uint8Array, plaintext: Uint8Array): Promise<Uint8Array> {
    return this.gcm(cryptoFramework.CryptoMode.ENCRYPT_MODE, key, nonce, aad, new Uint8Array(16), plaintext);
  }

  async aesGcmOpen(key: Uint8Array, nonce: Uint8Array, aad: Uint8Array, sealed: Uint8Array): Promise<Uint8Array> {
    if (sealed.length < 16) throw new Error('aes-gcm: too short');
    const ct = sealed.subarray(0, sealed.length - 16);
    const tag = sealed.subarray(sealed.length - 16);
    return this.gcm(cryptoFramework.CryptoMode.DECRYPT_MODE, key, nonce, aad, tag, ct);
  }
}
