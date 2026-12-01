// A byte stream with reads of exact lengths (PORT-SPEC §2.1: the relay's WebSocket is one stream of bytes, frames
// across messages as they come), and the length-prefixed frames on it (pkg/transport frame.go).

import { concat } from "./bytes";

/** Where bytes come from, in exact lengths (a yamux stream, a TLS connection). */
export interface Source {
  read(n: number): Promise<Uint8Array>;
}

/** Where bytes go out (a WebSocket, a yamux stream). */
export interface Sink {
  write(b: Uint8Array): Promise<void>;
  close(): void;
}

class Waiter {
  n: number;
  done: (b: Uint8Array) => void;
  fail: (e: Error) => void;

  constructor(n: number, done: (b: Uint8Array) => void, fail: (e: Error) => void) {
    this.n = n;
    this.done = done;
    this.fail = fail;
  }
}

/** Bytes as they arrive (push), read in exact lengths (read) or as they come (readSome). */
export class ByteQueue {
  private parts: Uint8Array[] = [];
  private size: number = 0;
  private waiter: Waiter | null = null;
  private ended: Error | null = null;

  push(b: Uint8Array): void {
    if (b.length === 0 || this.ended !== null) return;
    this.parts.push(b);
    this.size += b.length;
    this.wake();
  }

  /** No more bytes: a read waiting, or any after, fails with why. */
  end(why: Error): void {
    if (this.ended !== null) return;
    this.ended = why;
    this.wake();
  }

  buffered(): number {
    return this.size;
  }

  private take(n: number): Uint8Array {
    const all = this.parts.length === 1 ? this.parts[0] : concat(this.parts);
    const out = all.subarray(0, n);
    const rest = all.subarray(n);
    this.parts = rest.length > 0 ? [rest] : [];
    this.size = rest.length;
    return out;
  }

  private wake(): void {
    const w = this.waiter;
    if (w === null) return;
    const want = w.n === 0 ? 1 : w.n;
    if (this.size >= want) {
      this.waiter = null;
      w.done(this.take(w.n === 0 ? this.size : w.n));
    } else if (this.ended !== null) {
      this.waiter = null;
      w.fail(this.ended);
    }
  }

  /** Exactly n bytes, once they have all come. */
  read(n: number): Promise<Uint8Array> {
    return new Promise<Uint8Array>((done: (b: Uint8Array) => void, fail: (e: Error) => void) => {
      if (this.waiter !== null) {
        fail(new Error("one read at a time"));
        return;
      }
      if (n === 0) {
        done(new Uint8Array(0));
        return;
      }
      this.waiter = new Waiter(n, done, fail);
      this.wake();
    });
  }

  /** Whatever has come (at least a byte). */
  readSome(): Promise<Uint8Array> {
    return new Promise<Uint8Array>((done: (b: Uint8Array) => void, fail: (e: Error) => void) => {
      if (this.waiter !== null) {
        fail(new Error("one read at a time"));
        return;
      }
      this.waiter = new Waiter(0, done, fail);
      this.wake();
    });
  }
}

/** The largest frame the relay sends or takes (pkg/transport frame.go). */
export const MAX_FRAME = 1 << 20;

export function frame(body: Uint8Array): Uint8Array {
  const out = new Uint8Array(4 + body.length);
  const n = body.length;
  out[0] = (n >>> 24) & 255;
  out[1] = (n >>> 16) & 255;
  out[2] = (n >>> 8) & 255;
  out[3] = n & 255;
  out.set(body, 4);
  return out;
}

export async function readFrame(q: ByteQueue): Promise<Uint8Array> {
  const h = await q.read(4);
  const n = ((h[0] << 24) | (h[1] << 16) | (h[2] << 8) | h[3]) >>> 0;
  if (n > MAX_FRAME) throw new Error("frame too large: " + n);
  return q.read(n);
}
