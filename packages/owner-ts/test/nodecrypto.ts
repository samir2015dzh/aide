// The Crypto the tests use: Node's own (the app has HarmonyOS's).
import { createHash, createPrivateKey, createPublicKey, randomBytes, sign, verify } from "node:crypto";
import type { Crypto, DeviceKey } from "../src/crypto";

export const nodeCrypto: Crypto = {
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
