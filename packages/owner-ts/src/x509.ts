// The tunnel's certificates (PORT-SPEC §2.4, pkg/identity tlscert.go): self-signed, the device's key, its
// Credentials in a private extension. Built here in DER, and read back as far as the owner role needs (the key, the
// extension), no more: like the Go side, nothing checks the issuer, dates or self-signature.

import { concat, equal } from "./bytes";
import type { DeviceKey } from "./crypto";

function len(n: number): Uint8Array {
  if (n < 128) return new Uint8Array([n]);
  const out: number[] = [];
  let x = n;
  while (x > 0) {
    out.unshift(x & 255);
    x = Math.floor(x / 256);
  }
  return new Uint8Array([0x80 | out.length].concat(out));
}

export function tlv(tag: number, content: Uint8Array): Uint8Array {
  return concat([new Uint8Array([tag]), len(content.length), content]);
}

function seq(parts: Uint8Array[]): Uint8Array {
  return tlv(0x30, concat(parts));
}

/** An OID's DER (tag and contents) from its arcs. */
export function oid(arcs: number[]): Uint8Array {
  const out: number[] = [];
  const push = (v: number): void => {
    const b: number[] = [v & 127];
    let x = Math.floor(v / 128);
    while (x > 0) {
      b.unshift((x & 127) | 128);
      x = Math.floor(x / 128);
    }
    for (const c of b) out.push(c);
  };
  push(arcs[0] * 40 + arcs[1]);
  for (let i = 2; i < arcs.length; i++) push(arcs[i]);
  return tlv(0x06, new Uint8Array(out));
}

const ECDSA_SHA256 = oid([1, 2, 840, 10045, 4, 3, 2]);
const COMMON_NAME = oid([2, 5, 4, 3]);
const KEY_USAGE = oid([2, 5, 29, 15]);
const EXT_KEY_USAGE = oid([2, 5, 29, 37]);
const SERVER_AUTH = oid([1, 3, 6, 1, 5, 5, 7, 3, 1]);
const CLIENT_AUTH = oid([1, 3, 6, 1, 5, 5, 7, 3, 2]);
/** The extension carrying a peer's Credentials (identity credentialsOID 2.25.2134678098.236669552). */
export const CREDENTIALS_OID = oid([2, 25, 2134678098, 236669552]);

function utcTime(ms: number): Uint8Array {
  const d = new Date(ms);
  const two = (n: number): string => (n < 10 ? "0" : "") + n;
  const s = two(d.getUTCFullYear() % 100) + two(d.getUTCMonth() + 1) + two(d.getUTCDate()) + two(d.getUTCHours()) + two(d.getUTCMinutes()) + two(d.getUTCSeconds()) + "Z";
  const b = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) b[i] = s.charCodeAt(i);
  return tlv(0x17, b);
}

/** A positive INTEGER of these bytes, minimally encoded per DER. */
function integer(b: Uint8Array): Uint8Array {
  let i = 0;
  while (i < b.length - 1 && b[i] === 0) i++;
  const trimmed = i > 0 ? b.subarray(i) : b;
  if (trimmed.length === 0) return tlv(0x02, new Uint8Array([0]));
  return tlv(0x02, (trimmed[0] & 0x80) !== 0 ? concat([new Uint8Array([0]), trimmed]) : trimmed);
}

/**
 * The device's tunnel certificate (identity.TLSCertificate): CN aide, valid from an hour ago for a day, for signing,
 * server and client auth, its Credentials in the private extension, self-signed with the device key.
 */
export async function tunnelCertificate(key: DeviceKey, credentials: Uint8Array, serial: Uint8Array, nowMs: number): Promise<Uint8Array> {
  const alg = seq([ECDSA_SHA256]);
  const name = seq([tlv(0x31, seq([COMMON_NAME, tlv(0x13, new Uint8Array([0x61, 0x69, 0x64, 0x65]))]))]);
  const exts = tlv(0xa3, seq([
    seq([KEY_USAGE, tlv(0x01, new Uint8Array([0xff])), tlv(0x04, tlv(0x03, new Uint8Array([7, 0x80])))]),
    seq([EXT_KEY_USAGE, tlv(0x04, seq([SERVER_AUTH, CLIENT_AUTH]))]),
    seq([CREDENTIALS_OID, tlv(0x04, credentials)]),
  ]));
  const tbs = seq([tlv(0xa0, integer(new Uint8Array([2]))), integer(serial), alg, name,
    seq([utcTime(nowMs - 3600 * 1000), utcTime(nowMs + 24 * 3600 * 1000)]), name, key.spki(), exts]);
  const sig = await key.sign(tbs);
  return seq([tbs, alg, tlv(0x03, concat([new Uint8Array([0]), sig]))]);
}

class Tlv {
  tag: number = 0;
  start: number = 0;
  body: number = 0;
  end: number = 0;
}

function read(b: Uint8Array, at: number): Tlv {
  if (at < 0 || at + 2 > b.length) throw new Error("x509: truncated");
  const t = new Tlv();
  t.start = at;
  t.tag = b[at];
  let n = b[at + 1];
  let p = at + 2;
  if (n >= 0x80) {
    const k = n & 127;
    if (k === 0 || k > 4 || p + k > b.length) throw new Error("x509: invalid length");
    n = 0;
    for (let i = 0; i < k; i++) n = n * 256 + b[p + i];
    p += k;
  }
  t.body = p;
  t.end = p + n;
  if (t.end > b.length) throw new Error("x509: truncated");
  return t;
}

/** A certificate's public key (SPKI DER) and its Credentials extension's bytes (empty without one). */
export class PeerCert {
  spki: Uint8Array = new Uint8Array(0);
  credentials: Uint8Array = new Uint8Array(0);
}

export function parseCert(der: Uint8Array): PeerCert {
  const out = new PeerCert();
  const cert = read(der, 0);
  const tbs = read(der, cert.body);
  let at = tbs.body;
  let field = 0;
  while (at < tbs.end) {
    const t = read(der, at);
    if (t.tag === 0xa0) {
      at = t.end;
      continue; // the version
    }
    if (field === 5) out.spki = der.subarray(t.start, t.end); // serial, signature, issuer, validity, subject, then the key
    if (t.tag === 0xa3) {
      const list = read(der, t.body);
      let e = list.body;
      while (e < list.end) {
        const ext = read(der, e);
        const id = read(der, ext.body);
        if (equal(der.subarray(id.start, id.end), CREDENTIALS_OID)) {
          let v = read(der, id.end);
          if (v.tag === 0x01) v = read(der, v.end); // critical
          out.credentials = der.subarray(v.body, v.end);
        }
        e = ext.end;
      }
    }
    field++;
    at = t.end;
  }
  return out;
}
