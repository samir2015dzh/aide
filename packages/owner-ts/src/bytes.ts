// Bytes the owner role writes and reads (工单 #232 P4 R1, PORT-SPEC §4): protobuf's wire format, UTF-8, lowercase
// unpadded base32, and length-prefixed frames. Plain TypeScript in the ArkTS subset (no any, no untyped object
// literals, no platform APIs), so the same code runs in Node's tests and in the HarmonyOS app.

/** The bytes as one array. */
export function concat(parts: Uint8Array[]): Uint8Array {
  let n = 0;
  for (const p of parts) n += p.length;
  const out = new Uint8Array(n);
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export function equal(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

/** UTF-8 of a string (HarmonyOS has no global TextEncoder). */
export function utf8(s: string): Uint8Array {
  const out: number[] = [];
  for (let i = 0; i < s.length; i++) {
    let c = s.charCodeAt(i);
    if (c >= 0xd800 && c < 0xdc00 && i + 1 < s.length) {
      const d = s.charCodeAt(i + 1);
      if (d >= 0xdc00 && d < 0xe000) {
        c = 0x10000 + ((c - 0xd800) << 10) + (d - 0xdc00);
        i++;
      }
    }
    if (c < 0x80) out.push(c);
    else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
    else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    else out.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
  }
  return new Uint8Array(out);
}

/** The string UTF-8 bytes say (a byte that does not fit is U+FFFD). */
export function fromUtf8(b: Uint8Array): string {
  let s = "";
  let i = 0;
  while (i < b.length) {
    const c = b[i];
    let cp = 0xfffd;
    let n = 1;
    if (c < 0x80) cp = c;
    else if (c >= 0xc0 && c < 0xe0 && i + 1 < b.length) { cp = ((c & 31) << 6) | (b[i + 1] & 63); n = 2; }
    else if (c >= 0xe0 && c < 0xf0 && i + 2 < b.length) { cp = ((c & 15) << 12) | ((b[i + 1] & 63) << 6) | (b[i + 2] & 63); n = 3; }
    else if (c >= 0xf0 && i + 3 < b.length) { cp = ((c & 7) << 18) | ((b[i + 1] & 63) << 12) | ((b[i + 2] & 63) << 6) | (b[i + 3] & 63); n = 4; }
    s += String.fromCodePoint(cp);
    i += n;
  }
  return s;
}

const base32Alphabet = "abcdefghijklmnopqrstuvwxyz234567";

/** RFC 4648 base32, lowercase, without padding (identity.Fingerprint). */
export function base32(b: Uint8Array): string {
  let out = "";
  let bits = 0;
  let value = 0;
  for (let i = 0; i < b.length; i++) {
    value = ((value << 8) | b[i]) & 0xffff;
    bits += 8;
    while (bits >= 5) {
      out += base32Alphabet.charAt((value >> (bits - 5)) & 31);
      bits -= 5;
    }
  }
  if (bits > 0) out += base32Alphabet.charAt((value << (5 - bits)) & 31);
  return out;
}

export const WIRE_VARINT = 0;
export const WIRE_FIXED64 = 1;
export const WIRE_BYTES = 2;
export const WIRE_FIXED32 = 5;

/** Writes a protobuf message, field by field (deterministic: in the order written). */
export class ProtoWriter {
  private out: number[] = [];

  varint(v: number): ProtoWriter {
    let x = v;
    while (x >= 0x80) {
      this.out.push((x % 0x80) | 0x80);
      x = Math.floor(x / 0x80);
    }
    this.out.push(x);
    return this;
  }

  private tag(field: number, wire: number): void {
    this.varint(field * 8 + wire);
  }

  /** An unsigned integer field (uint32, uint64 up to 2^53, an enum, a bool as 0/1); a zero is left out. */
  uint(field: number, v: number): ProtoWriter {
    if (v !== 0) {
      this.tag(field, WIRE_VARINT);
      this.varint(v);
    }
    return this;
  }

  bool(field: number, v: boolean): ProtoWriter {
    return this.uint(field, v ? 1 : 0);
  }

  /** A bytes field; empty is left out unless always. */
  bytes(field: number, v: Uint8Array, always: boolean = false): ProtoWriter {
    if (v.length > 0 || always) {
      this.tag(field, WIRE_BYTES);
      this.varint(v.length);
      for (let i = 0; i < v.length; i++) this.out.push(v[i]);
    }
    return this;
  }

  string(field: number, v: string): ProtoWriter {
    return this.bytes(field, utf8(v));
  }

  /** A message field: its bytes, present even when empty. */
  message(field: number, v: Uint8Array): ProtoWriter {
    return this.bytes(field, v, true);
  }

  finish(): Uint8Array {
    return new Uint8Array(this.out);
  }
}

/** Reads a protobuf message field by field: next() for each, then the reader for its wire type. */
export class ProtoReader {
  private buf: Uint8Array;
  private at: number = 0;
  field: number = 0;
  wire: number = 0;

  constructor(buf: Uint8Array) {
    this.buf = buf;
  }

  /** The next field (false at the end). */
  next(): boolean {
    if (this.at >= this.buf.length) return false;
    const key = this.varint();
    this.field = Math.floor(key / 8);
    this.wire = key % 8;
    return true;
  }

  varint(): number {
    let v = 0;
    let mul = 1;
    for (let i = 0; i < 10; i++) {
      if (this.at >= this.buf.length) throw new Error("protobuf: truncated varint");
      const b = this.buf[this.at++];
      v += (b & 0x7f) * mul;
      if (b < 0x80) return v;
      mul *= 0x80;
    }
    throw new Error("protobuf: varint too long");
  }

  bytes(): Uint8Array {
    const n = this.varint();
    if (this.at + n > this.buf.length) throw new Error("protobuf: truncated field");
    const v = this.buf.subarray(this.at, this.at + n);
    this.at += n;
    return v;
  }

  string(): string {
    return fromUtf8(this.bytes());
  }

  /** Skips the field just read by next(). */
  skip(): void {
    switch (this.wire) {
      case WIRE_VARINT: this.varint(); break;
      case WIRE_FIXED64: this.at += 8; break;
      case WIRE_BYTES: this.bytes(); break;
      case WIRE_FIXED32: this.at += 4; break;
      default: throw new Error("protobuf: unknown wire type " + this.wire);
    }
  }
}

/** A google.protobuf.Timestamp's seconds (nanoseconds dropped). */
export function timestampSeconds(b: Uint8Array): number {
  const r = new ProtoReader(b);
  let s = 0;
  while (r.next()) {
    if (r.field === 1 && r.wire === WIRE_VARINT) s = r.varint();
    else r.skip();
  }
  return s;
}

export function timestamp(seconds: number): Uint8Array {
  return new ProtoWriter().uint(1, seconds).finish();
}
