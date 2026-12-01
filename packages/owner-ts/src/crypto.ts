// The cryptography the owner role needs (PORT-SPEC §4), as the platform gives it: Node's in the tests
// (test/nodecrypto.ts), HarmonyOS's Crypto Architecture Kit and HUKS in the app. Keys cross as bytes: public keys
// as SPKI DER (P-256, uncompressed point), signatures as ASN.1 DER, as the Go side (pkg/identity) has them.

export interface Crypto {
  sha256(data: Uint8Array): Promise<Uint8Array>;
  /** Whether sig (ASN.1 DER) is spki's ECDSA P-256 signature over SHA-256(message). */
  verifyP256(spki: Uint8Array, message: Uint8Array, sig: Uint8Array): Promise<boolean>;
  random(n: number): Uint8Array;
}

/** A key this device holds (its device key): its public half, and signing with it (ECDSA P-256 over SHA-256, DER). */
export interface DeviceKey {
  spki(): Uint8Array;
  sign(message: Uint8Array): Promise<Uint8Array>;
}
