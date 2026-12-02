// Who is who (PORT-SPEC §1, the Go pkg/identity): key ids and the ids they make, the Signed envelope, and the
// owner's root chain with the certificates its keys sign. Interoperates with Go byte for byte; checked against what
// Go makes (testdata/identity.json).

import { base32, concat, equal, ProtoReader, ProtoWriter, utf8, WIRE_BYTES, WIRE_VARINT } from "./bytes";
import type { Crypto, DeviceKey } from "./crypto";

/** What a signer signs before the type (internal/legacy SignPrefix: the name from before the rename). */
const SIGN_PREFIX = "hermesh-sig-v1\u0000";
/** SIGNATURE_ALGORITHM_ECDSA_P256_SHA256. */
export const ALG_P256 = 1;

/** A Signed's type for a message's full proto name (legacy.SignedType: "aide." is signed as "hermesh."). */
export function signedType(protoName: string): string {
  return protoName.startsWith("aide.") ? "hermesh." + protoName.substring(5) : protoName;
}

export const TYPE_ROOT_CERT = signedType("aide.identity.v1.RootCert");
export const TYPE_DEVICE_CERT = signedType("aide.identity.v1.OwnerDeviceCert");
export const TYPE_MACHINE_CERT = signedType("aide.identity.v1.MachineCert");
export const TYPE_GRANT = signedType("aide.identity.v1.Grant");
export const TYPE_ERASE_ORDER = signedType("aide.identity.v1.EraseOrder");
export const TYPE_ERASE_ACK = signedType("aide.identity.v1.EraseAck");

/** The SPKI DER of a P-256 key with an uncompressed point is these 26 bytes and the 65 of the point. */
const P256_SPKI_HEAD = new Uint8Array([
  0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
  0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
]);

/** Throws unless spki is a P-256 public key as Go marshals it (MarshalPublicKey). */
export function checkP256(spki: Uint8Array): void {
  if (spki.length !== 91 || !equal(spki.subarray(0, 26), P256_SPKI_HEAD) || spki[26] !== 0x04) {
    throw new Error("not a P-256 public key");
  }
}

/** Fingerprint: lowercase unpadded base32 of SHA-256(SPKI); a key's id. */
export async function fingerprint(c: Crypto, spki: Uint8Array): Promise<string> {
  return base32(await c.sha256(spki));
}

export async function ownerIdOf(c: Crypto, firstRootKey: Uint8Array): Promise<string> {
  return "o_" + (await fingerprint(c, firstRootKey)).substring(0, 24);
}

export async function machineIdOf(c: Crypto, spki: Uint8Array): Promise<string> {
  return "m_" + (await fingerprint(c, spki)).substring(0, 24);
}

export async function clientIdOf(c: Crypto, spki: Uint8Array): Promise<string> {
  return "c_" + (await fingerprint(c, spki)).substring(0, 24);
}

/** The exact bytes a signer signs. */
export function signingInput(type: string, body: Uint8Array): Uint8Array {
  return concat([utf8(SIGN_PREFIX + type + "\u0000"), body]);
}

/** aide.identity.v1.Signed. */
export class Signed {
  type: string = "";
  body: Uint8Array = new Uint8Array(0);
  signerKeyId: string = "";
  alg: number = 0;
  signature: Uint8Array = new Uint8Array(0);

  static decode(b: Uint8Array): Signed {
    const s = new Signed();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) s.type = r.string();
      else if (r.field === 2 && r.wire === WIRE_BYTES) s.body = r.bytes();
      else if (r.field === 3 && r.wire === WIRE_BYTES) s.signerKeyId = r.string();
      else if (r.field === 4 && r.wire === WIRE_VARINT) s.alg = r.varint();
      else if (r.field === 5 && r.wire === WIRE_BYTES) s.signature = r.bytes();
      else r.skip();
    }
    return s;
  }

  encode(): Uint8Array {
    return new ProtoWriter().string(1, this.type).bytes(2, this.body).string(3, this.signerKeyId)
      .uint(4, this.alg).bytes(5, this.signature).finish();
  }
}

/** Checks s is spki's signature of a message of the type wanted, and gives its body (pkg/identity VerifyWith). */
export async function verifyWith(c: Crypto, s: Signed, spki: Uint8Array, type: string): Promise<Uint8Array> {
  if (s.type !== type) throw new Error(`signed type "${s.type}", want "${type}"`);
  if (s.alg !== ALG_P256) throw new Error("unsupported signature algorithm " + s.alg);
  if (s.signerKeyId !== (await fingerprint(c, spki))) throw new Error("bad signature: signer key mismatch");
  if (!(await c.verifyP256(spki, signingInput(s.type, s.body), s.signature))) throw new Error("bad signature");
  return s.body;
}

export class RootKey {
  publicKey: Uint8Array = new Uint8Array(0);
  label: string = "";
  platform: string = "";
}

/** aide.identity.v1.RootCert. */
export class RootCert {
  ownerId: string = "";
  rootKeys: RootKey[] = [];
  version: number = 0;

  static decode(b: Uint8Array): RootCert {
    const rc = new RootCert();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) rc.ownerId = r.string();
      else if (r.field === 3 && r.wire === WIRE_BYTES) {
        const k = new RootKey();
        const kr = new ProtoReader(r.bytes());
        while (kr.next()) {
          if (kr.field === 1 && kr.wire === WIRE_BYTES) k.publicKey = kr.bytes();
          else if (kr.field === 2 && kr.wire === WIRE_BYTES) k.label = kr.string();
          else if (kr.field === 3 && kr.wire === WIRE_BYTES) k.platform = kr.string();
          else kr.skip();
        }
        rc.rootKeys.push(k);
      } else if (r.field === 4 && r.wire === WIRE_VARINT) rc.version = r.varint();
      else r.skip();
    }
    return rc;
  }
}

/** aide.identity.v1.RootChain: the root certs, v1 first. */
export class RootChain {
  certs: Signed[] = [];

  static decode(b: Uint8Array): RootChain {
    const c = new RootChain();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) c.certs.push(Signed.decode(r.bytes()));
      else r.skip();
    }
    return c;
  }

  encode(): Uint8Array {
    const w = new ProtoWriter();
    for (const s of this.certs) w.message(1, s.encode());
    return w.finish();
  }
}

/** aide.identity.v1.OwnerDeviceCert. */
export class DeviceCert {
  ownerId: string = "";
  devicePublicKey: Uint8Array = new Uint8Array(0);
  label: string = "";

  static decode(b: Uint8Array): DeviceCert {
    const d = new DeviceCert();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) d.ownerId = r.string();
      else if (r.field === 2 && r.wire === WIRE_BYTES) d.devicePublicKey = r.bytes();
      else if (r.field === 3 && r.wire === WIRE_BYTES) d.label = r.string();
      else r.skip();
    }
    return d;
  }
}

/** aide.identity.v1.MachineCert. */
export class MachineCert {
  ownerId: string = "";
  machineId: string = "";
  machinePublicKey: Uint8Array = new Uint8Array(0);
  deviceKeyId: string = "";

  static decode(b: Uint8Array): MachineCert {
    const m = new MachineCert();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) m.ownerId = r.string();
      else if (r.field === 2 && r.wire === WIRE_BYTES) m.machineId = r.string();
      else if (r.field === 3 && r.wire === WIRE_BYTES) m.machinePublicKey = r.bytes();
      else if (r.field === 6 && r.wire === WIRE_BYTES) m.deviceKeyId = r.string();
      else r.skip();
    }
    return m;
  }
}

function sameSigned(a: Signed, b: Signed): boolean {
  return a.type === b.type && a.signerKeyId === b.signerKeyId && a.alg === b.alg &&
    equal(a.body, b.body) && equal(a.signature, b.signature);
}

/**
 * The owner's root chain as this device holds it, and what its current root keys sign (pkg/identity Trust): a longer
 * chain that agrees with the one held is taken; v1 is the one key the owner id names, signed by itself; each later
 * version is signed by a key of the one before; certificates are checked against the newest version's keys.
 */
export class Trust {
  readonly ownerId: string;
  private c: Crypto;
  private chain: Signed[] = [];
  private root: RootCert | null = null;
  private rootKeys: Map<string, Uint8Array> = new Map<string, Uint8Array>();

  constructor(c: Crypto, ownerId: string) {
    this.c = c;
    this.ownerId = ownerId;
  }

  clone(): Trust {
    const t = new Trust(this.c, this.ownerId);
    t.chain = this.chain.slice();
    t.root = this.root;
    t.rootKeys = new Map<string, Uint8Array>();
    this.rootKeys.forEach((v: Uint8Array, k: string) => { t.rootKeys.set(k, v); });
    return t;
  }

  rootChain(): RootChain {
    const rc = new RootChain();
    rc.certs = this.chain.slice();
    return rc;
  }

  rootVersion(): number {
    return this.root === null ? 0 : this.root.version;
  }

  /** Takes a longer chain that agrees with the one held (true), keeps the one held for a shorter or equal one (false). */
  async acceptRootChain(chain: RootChain): Promise<boolean> {
    const certs = chain.certs;
    if (certs.length === 0) throw new Error("empty root chain");
    const heldChain = this.chain.slice();
    const heldLen = heldChain.length;
    for (let i = 0; i < heldLen && i < certs.length; i++) {
      if (!sameSigned(heldChain[i], certs[i])) throw new Error(`conflicting root cert v${i + 1}`);
    }
    if (certs.length <= heldLen) return false;
    let prev = this.root;
    let prevKeys = this.rootKeys;
    for (let i = heldLen; i < certs.length; i++) {
      const s = certs[i];
      const rc = RootCert.decode(s.body);
      if (rc.ownerId !== this.ownerId) throw new Error("root cert is for a different owner");
      const keys = new Map<string, Uint8Array>();
      for (const k of rc.rootKeys) {
        checkP256(k.publicKey);
        keys.set(await fingerprint(this.c, k.publicKey), k.publicKey);
      }
      if (keys.size === 0 || keys.size !== rc.rootKeys.length) throw new Error("root cert needs distinct root keys");
      let signers = prevKeys;
      if (prev === null) {
        if (rc.version !== 1 || rc.rootKeys.length !== 1 || (await ownerIdOf(this.c, rc.rootKeys[0].publicKey)) !== this.ownerId) {
          throw new Error("root cert v1 must list the one key the owner id names");
        }
        signers = keys;
      } else if (rc.version !== prev.version + 1) {
        throw new Error(`root cert v${rc.version} does not follow v${prev.version}`);
      }
      const pub = signers.get(s.signerKeyId);
      if (pub === undefined) throw new Error(`root cert v${rc.version} is not signed by a device of v${rc.version - 1}`);
      await verifyWith(this.c, s, pub, TYPE_ROOT_CERT);
      prev = rc;
      prevKeys = keys;
    }
    // Re-check against current chain after async verification: never downgrade or accept a forked chain.
    for (let i = 0; i < this.chain.length && i < certs.length; i++) {
      if (!sameSigned(this.chain[i], certs[i])) throw new Error(`conflicting root cert v${i + 1}`);
    }
    if (certs.length <= this.chain.length) return false;
    this.chain = certs.slice();
    this.root = prev;
    this.rootKeys = prevKeys;
    return true;
  }

  private async byRoot(s: Signed, type: string): Promise<Uint8Array> {
    const pub = this.rootKeys.get(s.signerKeyId);
    if (pub === undefined) throw new Error("not signed by a current owner root key");
    return verifyWith(this.c, s, pub, type);
  }

  async verifyDeviceCert(s: Signed): Promise<DeviceCert> {
    const d = DeviceCert.decode(await this.byRoot(s, TYPE_DEVICE_CERT));
    if (d.ownerId !== this.ownerId) throw new Error("device cert: wrong owner");
    checkP256(d.devicePublicKey);
    return d;
  }

  /** A grant's body, once its signature is a current root key's (its terms, owner and dates are the caller's to check). */
  async verifyGrant(s: Signed): Promise<Uint8Array> {
    return this.byRoot(s, TYPE_GRANT);
  }

  async verifyMachineCert(s: Signed): Promise<MachineCert> {
    const m = MachineCert.decode(await this.byRoot(s, TYPE_MACHINE_CERT));
    if (m.ownerId !== this.ownerId) throw new Error("machine cert: wrong owner");
    checkP256(m.machinePublicKey);
    if (m.machineId !== (await machineIdOf(this.c, m.machinePublicKey))) throw new Error("machine cert: machine id does not match key");
    return m;
  }

  async verifyEraseOrder(s: Signed): Promise<EraseOrder> {
    const o = EraseOrder.decode(await this.byRoot(s, TYPE_ERASE_ORDER));
    if (o.ownerId !== this.ownerId || o.eraseId === "") throw new Error("erase order: wrong owner");
    return o;
  }
}

/** aide.identity.v1.EraseOrder. */
export class EraseOrder {
  ownerId: string = "";
  eraseId: string = "";
  by: string = "";

  static decode(b: Uint8Array): EraseOrder {
    const o = new EraseOrder();
    const r = new ProtoReader(b);
    while (r.next()) {
      if (r.field === 1 && r.wire === WIRE_BYTES) o.ownerId = r.string();
      else if (r.field === 2 && r.wire === WIRE_BYTES) o.eraseId = r.string();
      else if (r.field === 4 && r.wire === WIRE_BYTES) o.by = r.string();
      else r.skip();
    }
    return o;
  }
}

/** aide.identity.v1.EraseAck. */
export class EraseAck {
  eraseId: string = "";
  publicKey: Uint8Array = new Uint8Array(0);
  subject: string = "";
  deviceCert: Signed | null = null;

  encode(): Uint8Array {
    const w = new ProtoWriter();
    w.string(1, this.eraseId);
    w.bytes(2, this.publicKey);
    w.string(3, this.subject);
    if (this.deviceCert !== null) w.message(4, this.deviceCert.encode());
    return w.finish();
  }
}

/** Signs an EraseAck with key so the relay can record that this device received and is executing the erase order. */
export async function signEraseAck(c: Crypto, key: DeviceKey, eraseId: string, subject: string, deviceCert: Signed | null): Promise<Signed> {
  const ack = new EraseAck();
  ack.eraseId = eraseId;
  ack.publicKey = key.spki();
  ack.subject = subject;
  ack.deviceCert = deviceCert;
  const s = new Signed();
  s.type = TYPE_ERASE_ACK;
  s.body = ack.encode();
  s.signerKeyId = await fingerprint(c, key.spki());
  s.alg = ALG_P256;
  s.signature = await key.sign(signingInput(s.type, s.body));
  return s;
}
