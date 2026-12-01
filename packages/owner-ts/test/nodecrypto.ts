// The Crypto the tests use: Node's own (the app has HarmonyOS's).
import { createCipheriv, createDecipheriv, createHash, createHmac, createPrivateKey, createPublicKey, diffieHellman, generateKeyPairSync, randomBytes, sign, verify } from "node:crypto";
import type { Crypto, DeviceKey, KeyShare, TlsCrypto } from "../src/crypto";

export const nodeCrypto: TlsCrypto = {
  async sha256(data) {
    return new Uint8Array(createHash("sha256").update(data).digest());
  },
  async verifyP256(spki, message, sig) {
    const key = createPublicKey({ key: Buffer.from(spki), format: "der", type: "spki" });
    return verify("sha256", message, { key, dsaEncoding: "der" }, sig);
  },
  random(n) {
    return new Uint8Array(randomBytes(n));
  },
  async x25519(): Promise<KeyShare> {
    const { publicKey, privateKey } = generateKeyPairSync("x25519");
    const raw = new Uint8Array(publicKey.export({ format: "der", type: "spki" })).subarray(12);
    return {
      publicKey: () => raw,
      async shared(peer) {
        const der = Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(peer)]);
        return new Uint8Array(diffieHellman({ privateKey, publicKey: createPublicKey({ key: der, format: "der", type: "spki" }) }));
      },
    };
  },
  async hmacSha256(key, data) {
    return new Uint8Array(createHmac("sha256", key).update(data).digest());
  },
  async aesGcmSeal(key, nonce, aad, plaintext) {
    const c = createCipheriv("aes-128-gcm", key, nonce);
    c.setAAD(aad);
    return new Uint8Array(Buffer.concat([c.update(plaintext), c.final(), c.getAuthTag()]));
  },
  async aesGcmOpen(key, nonce, aad, sealed) {
    const d = createDecipheriv("aes-128-gcm", key, nonce);
    d.setAAD(aad);
    d.setAuthTag(sealed.subarray(sealed.length - 16));
    return new Uint8Array(Buffer.concat([d.update(sealed.subarray(0, sealed.length - 16)), d.final()]));
  },
};

/** A device key from PKCS #8 DER (a fixture's), or a new one. */
export function nodeKey(pkcs8?: Uint8Array): DeviceKey {
  const priv = pkcs8 ? createPrivateKey({ key: Buffer.from(pkcs8), format: "der", type: "pkcs8" })
    : createPrivateKey(require_generate());
  const spki = new Uint8Array(createPublicKey(priv).export({ format: "der", type: "spki" }));
  return {
    spki: () => spki,
    sign: async (message) => new Uint8Array(sign("sha256", message, { key: priv, dsaEncoding: "der" })),
  };
}

function require_generate() {
  // generateKeyPairSync without a top-level import cycle in the fixture path.
  const { generateKeyPairSync } = process.getBuiltinModule("node:crypto");
  return generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey.export({ format: "pem", type: "pkcs8" });
}
