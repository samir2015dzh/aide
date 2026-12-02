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

/** UTF-8 of a string (HarmonyOS has no global TextEncoder); lone surrogates become U+FFFD. */
export function utf8(s: string): Uint8Array {
  const out: number[] = [];
  for (let i = 0; i < s.length; i++) {
    let c = s.charCodeAt(i);
    if (c >= 0xd800 && c < 0xdc00) {
      if (i + 1 < s.length) {
        const d = s.charCodeAt(i + 1);
        if (d >= 0xdc00 && d < 0xe000) {
          c = 0x10000 + ((c - 0xd800) << 10) + (d - 0xdc00);
          i++;
        } else {
          c = 0xfffd;
        }
      } else {
        c = 0xfffd;
      }
    } else if (c >= 0xdc00 && c < 0xe000) {
      c = 0xfffd;
    }
    if (c < 0x80) out.push(c);
    else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
    else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    else out.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
  }
  return new Uint8Array(out);
}

/** The string UTF-8 bytes say (invalid, truncated, surrogate or overlong sequences become U+FFFD). */
export function fromUtf8(b: Uint8Array): string {
  let s = "";
  let i = 0;
  while (i < b.length) {
    const c = b[i];
    if (c < 0x80) {
      s += String.fromCharCode(c);
      i++;
      continue;
    }
    let cp = 0xfffd;
    let n = 1;
    if (c >= 0xc2 && c < 0xe0 && i + 1 < b.length) {
      const b1 = b[i + 1];
      if ((b1 & 0xc0) === 0x80) {
        cp = ((c & 0x1f) << 6) | (b1 & 0x3f);
        n = 2;
      }
    } else if (c >= 0xe0 && c < 0xf0 && i + 2 < b.length) {
      const b1 = b[i + 1];
      const b2 = b[i + 2];
      if ((b1 & 0xc0) === 0x80 && (b2 & 0xc0) === 0x80) {
        const cand = ((c & 0x0f) << 12) | ((b1 & 0x3f) << 6) | (b2 & 0x3f);
        if (cand >= 0x800 && (cand < 0xd800 || cand > 0xdfff)) {
          cp = cand;
          n = 3;
        }
      }
    } else if (c >= 0xf0 && c <= 0xf4 && i + 3 < b.length) {
      const b1 = b[i + 1];
      const b2 = b[i + 2];
      const b3 = b[i + 3];
      if ((b1 & 0xc0) === 0x80 && (b2 & 0xc0) === 0x80 && (b3 & 0xc0) === 0x80) {
        const cand = ((c & 0x07) << 18) | ((b1 & 0x3f) << 12) | ((b2 & 0x3f) << 6) | (b3 & 0x3f);
        if (cand >= 0x10000 && cand <= 0x10ffff) {
          cp = cand;
          n = 4;
        }
      }
    }
    s += String.fromCodePoint(cp);
    i += n;
  }
  return s;
}

/** Truncates s to at most max UTF-16 code units without splitting a surrogate pair. */
export function truncateUtf16Safe(s: string, max: number): string {
  if (s.length <= max) return s;
  if (max <= 0) return "";
  let end = max;
  const last = s.charCodeAt(end - 1);
  if (last >= 0xd800 && last < 0xdc00) end--;
  return s.substring(0, end);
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

/** RFC 4648 base64 (standard or URL-safe, padded or unpadded) to bytes. */
export function base64Decode(s: string): Uint8Array {
  const clean = s.replace(/\s+/g, "").replace(/=+$/, "");
  const out: number[] = [];
  let bits = 0;
  let value = 0;
  for (let i = 0; i < clean.length; i++) {
    const ch = clean.charCodeAt(i);
    let v = -1;
    if (ch >= 65 && ch <= 90) v = ch - 65; // A-Z
    else if (ch >= 97 && ch <= 122) v = ch - 71; // a-z
    else if (ch >= 48 && ch <= 57) v = ch + 4; // 0-9
    else if (ch === 43 || ch === 45) v = 62; // + or -
    else if (ch === 47 || ch === 95) v = 63; // / or _
    else throw new Error("base64: invalid character");
    value = (value << 6) | v;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out.push((value >>> bits) & 255);
    }
  }
  return new Uint8Array(out);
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

  /** A field's key, for the value written next (varint, int64, double, or bytes with its length). */
  tagged(field: number, wire: number): ProtoWriter {
    this.tag(field, wire);
    return this;
  }

  /** A signed integer (int32, int64, an enum) as a varint: a negative one in ten bytes, two's complement. */
  int64(v: number): ProtoWriter {
    if (v >= 0) return this.varint(v);
    const abs = -v;
    let lo = abs % 0x100000000;
    let hi = Math.floor(abs / 0x100000000);
    lo = (~lo + 1) >>> 0;
    hi = (~hi + (lo === 0 ? 1 : 0)) >>> 0;
    for (let i = 0; i < 9; i++) {
      this.out.push((lo & 0x7f) | 0x80);
      lo = ((lo >>> 7) | (hi << 25)) >>> 0;
      hi = hi >>> 7;
    }
    this.out.push(lo & 1);
    return this;
  }

  /** A double, eight bytes little-endian. */
  double(v: number): ProtoWriter {
    const d = new DataView(new ArrayBuffer(8));
    d.setFloat64(0, v, true);
    for (let i = 0; i < 8; i++) this.out.push(d.getUint8(i));
    return this;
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

  /** Whether bytes are left (packed values). */
  more(): boolean {
    return this.at < this.buf.length;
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

  /** A signed varint (int64, an enum): ten bytes with the top bit set are negative. */
  int64(): number {
    let lo = 0;
    let hi = 0;
    for (let i = 0; i < 10; i++) {
      if (this.at >= this.buf.length) throw new Error("protobuf: truncated varint");
      const b = this.buf[this.at++];
      if (i < 4) lo = (lo | ((b & 0x7f) << (7 * i))) >>> 0;
      else if (i === 4) {
        lo = (lo | ((b & 0x0f) << 28)) >>> 0;
        hi = (b & 0x7f) >>> 4;
      } else hi = (hi | ((b & 0x7f) << (7 * i - 32))) >>> 0;
      if (b < 0x80) {
        if ((hi & 0x80000000) !== 0) return -((~hi >>> 0) * 0x100000000 + (~lo >>> 0) + 1);
        return hi * 0x100000000 + lo;
      }
    }
    throw new Error("protobuf: varint too long");
  }

  int32(): number {
    return this.int64() | 0;
  }

  uint32(): number {
    return this.varint() % 0x100000000;
  }

  double(): number {
    if (this.at + 8 > this.buf.length) throw new Error("protobuf: truncated double");
    const d = new DataView(this.buf.buffer, this.buf.byteOffset + this.at, 8);
    this.at += 8;
    return d.getFloat64(0, true);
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

/** A copy of b (decoded bytes fields do not keep the whole message alive). */
export function copy(b: Uint8Array): Uint8Array {
  return new Uint8Array(b);
}

/** A map's keys in order (encoding is deterministic, as Go's with Deterministic set). */
export function sortedKeys<V>(m: Map<string, V>): string[] {
  const out: string[] = [];
  m.forEach((v: V, k: string) => {
    out.push(k);
  });
  out.sort((a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0));
  return out;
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
