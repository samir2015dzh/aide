// HPACK (RFC 7541) for the HTTP/2 client (PORT-SPEC M6): headers decoded as the relay and the machines encode them (indexed
// fields, the dynamic table, Huffman strings), and encoded as literals never added to the table (valid for any
// decoder, and nothing to keep in step).

import { fromUtf8, utf8 } from "./bytes";
import { HUFFMAN_CODES, HUFFMAN_LENGTHS, STATIC_NAMES, STATIC_VALUES } from "./hpacktables";

export class Header {
  name: string;
  value: string;
  constructor(name: string, value: string) {
    this.name = name;
    this.value = value;
  }
}

/** The Huffman code of each length, code → byte (and 256 for EOS, never in a valid string). */
const byLength: Map<number, Map<number, number>> = new Map<number, Map<number, number>>();
for (let i = 0; i < 256; i++) {
  let m = byLength.get(HUFFMAN_LENGTHS[i]);
  if (m === undefined) {
    m = new Map<number, number>();
    byLength.set(HUFFMAN_LENGTHS[i], m);
  }
  m.set(HUFFMAN_CODES[i], i);
}

export function huffmanDecode(b: Uint8Array): Uint8Array {
  const out: number[] = [];
  let code = 0;
  let len = 0;
  for (let i = 0; i < b.length; i++) {
    for (let bit = 7; bit >= 0; bit--) {
      code = code * 2 + ((b[i] >> bit) & 1);
      len++;
      const m = byLength.get(len);
      if (m !== undefined) {
        const sym = m.get(code);
        if (sym !== undefined) {
          out.push(sym);
          code = 0;
          len = 0;
        }
      }
      if (len > 30) throw new Error("hpack: bad Huffman code");
    }
  }
  // What is left is padding: at most 7 bits, all ones.
  if (len > 7 || code !== (1 << len) - 1) throw new Error("hpack: bad Huffman padding");
  return new Uint8Array(out);
}

class Reader {
  private b: Uint8Array;
  at: number = 0;
  constructor(b: Uint8Array) {
    this.b = b;
  }
  more(): boolean {
    return this.at < this.b.length;
  }
  peek(): number {
    if (this.at >= this.b.length) throw new Error("hpack: unexpected end of block");
    return this.b[this.at];
  }
  /** An integer with an n-bit prefix (RFC 7541 §5.1). */
  int(n: number): number {
    if (this.at >= this.b.length) throw new Error("hpack: truncated integer");
    const max = (1 << n) - 1;
    let v = this.b[this.at++] & max;
    if (v < max) return v;
    let m = 1;
    for (;;) {
      if (this.at >= this.b.length) throw new Error("hpack: truncated integer");
      const c = this.b[this.at++];
      v += (c & 127) * m;
      m *= 128;
      if ((c & 128) === 0) return v;
      if (m > 2 ** 28) throw new Error("hpack: integer too large");
    }
  }
  string(): string {
    const huff = (this.peek() & 0x80) !== 0;
    const n = this.int(7);
    if (this.at + n > this.b.length) throw new Error("hpack: truncated string");
    const raw = this.b.subarray(this.at, this.at + n);
    this.at += n;
    return fromUtf8(huff ? huffmanDecode(raw) : raw);
  }
}

/** An entry's size in the dynamic table (RFC 7541 §4.1): its octets and 32. */
function octets(h: Header): number {
  return utf8(h.name).length + utf8(h.value).length + 32;
}

const MAX_DYNAMIC_TABLE_SIZE = 4096;

/** Decodes the header blocks of one connection, in order (they share its dynamic table). */
export class HpackDecoder {
  private table: Header[] = [];
  private size: number = 0;
  private max: number = MAX_DYNAMIC_TABLE_SIZE;

  private entry(i: number): Header {
    if (i >= 1 && i <= STATIC_NAMES.length) return new Header(STATIC_NAMES[i - 1], STATIC_VALUES[i - 1]);
    const d = i - STATIC_NAMES.length - 1;
    if (d < 0 || d >= this.table.length) throw new Error("hpack: index " + i + " out of range");
    return this.table[d];
  }

  private add(h: Header): void {
    this.table.unshift(h);
    this.size += octets(h);
    this.evict();
  }

  private evict(): void {
    while (this.size > this.max && this.table.length > 0) {
      const h = this.table.pop();
      if (h !== undefined) this.size -= octets(h);
    }
  }

  decode(block: Uint8Array): Header[] {
    const r = new Reader(block);
    const out: Header[] = [];
    while (r.more()) {
      const c = r.peek();
      if ((c & 0x80) !== 0) {
        out.push(this.entry(r.int(7)));
      } else if ((c & 0xc0) === 0x40) {
        const i = r.int(6);
        const name = i === 0 ? r.string() : this.entry(i).name;
        const h = new Header(name, r.string());
        this.add(h);
        out.push(h);
      } else if ((c & 0xe0) === 0x20) {
        if (out.length > 0) throw new Error("hpack: dynamic table size update after header");
        const nextMax = r.int(5);
        if (nextMax > MAX_DYNAMIC_TABLE_SIZE) throw new Error("hpack: dynamic table size exceeds limit");
        this.max = nextMax;
        this.evict();
      } else {
        const i = r.int(4);
        const name = i === 0 ? r.string() : this.entry(i).name;
        out.push(new Header(name, r.string()));
      }
    }
    return out;
  }
}

function writeInt(out: number[], first: number, n: number, v: number): void {
  const max = (1 << n) - 1;
  if (v < max) {
    out.push(first | v);
    return;
  }
  out.push(first | max);
  let x = v - max;
  while (x >= 128) {
    out.push((x % 128) | 128);
    x = Math.floor(x / 128);
  }
  out.push(x);
}

function writeString(out: number[], s: string): void {
  const b = utf8(s);
  writeInt(out, 0, 7, b.length);
  for (let i = 0; i < b.length; i++) out.push(b[i]);
}

/** A header block of literals without indexing (names lowercased, as HTTP/2 wants). */
export function hpackEncode(headers: Header[]): Uint8Array {
  const out: number[] = [];
  for (const h of headers) {
    out.push(0);
    writeString(out, h.name.toLowerCase());
    writeString(out, h.value);
  }
  return new Uint8Array(out);
}
