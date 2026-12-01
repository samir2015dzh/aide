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

/** An ephemeral X25519 key for one TLS handshake: its public half (32 bytes), and the secret shared with a peer's. */
export interface KeyShare {
  publicKey(): Uint8Array;
  shared(peer: Uint8Array): Promise<Uint8Array>;
}

/** What TLS 1.3 needs besides Crypto (the machine tunnel, PORT-SPEC §2.4): X25519, HMAC-SHA256, AES-128-GCM. */
export interface TlsCrypto extends Crypto {
  x25519(): Promise<KeyShare>;
  hmacSha256(key: Uint8Array, data: Uint8Array): Promise<Uint8Array>;
  /** AES-GCM with a 12-byte nonce: the ciphertext with its 16-byte tag after it. */
  aesGcmSeal(key: Uint8Array, nonce: Uint8Array, aad: Uint8Array, plaintext: Uint8Array): Promise<Uint8Array>;
  /** Opens what aesGcmSeal sealed; rejects when the tag does not match. */
  aesGcmOpen(key: Uint8Array, nonce: Uint8Array, aad: Uint8Array, sealed: Uint8Array): Promise<Uint8Array>;
}
