// yamux, client side (hashicorp/yamux v0.1.2 as pkg/transport configures it; PORT-SPEC §2.3): streams over the relay
// connection, each with flow control, and pings. Streams are opened by this side only (odd ids); one the relay
// opens is reset.

import { ByteQueue } from "./stream";
import type { Sink, Source } from "./stream";

const TYPE_DATA = 0;
const TYPE_WINDOW = 1;
const TYPE_PING = 2;
const TYPE_GOAWAY = 3;
const SYN = 1;
const ACK = 2;
const FIN = 4;
const RST = 8;
/** A stream's window at its start, both ways (yamux initialStreamWindow). */
const WINDOW = 256 * 1024;
/** The most data sent in one frame. */
const CHUNK = 16 * 1024;

function header(type: number, flags: number, id: number, length: number): Uint8Array {
  const h = new Uint8Array(12);
  h[1] = type;
  h[2] = (flags >>> 8) & 255;
  h[3] = flags & 255;
  h[4] = (id >>> 24) & 255; h[5] = (id >>> 16) & 255; h[6] = (id >>> 8) & 255; h[7] = id & 255;
  h[8] = (length >>> 24) & 255; h[9] = (length >>> 16) & 255; h[10] = (length >>> 8) & 255; h[11] = length & 255;
  return h;
}

function u32(b: Uint8Array, at: number): number {
  return ((b[at] << 24) | (b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3]) >>> 0;
}

class Pending {
  done: () => void;
  constructor(done: () => void) {
    this.done = done;
  }
}

class PendingPing {
  done: () => void;
  fail: (e: Error) => void;
  constructor(done: () => void, fail: (e: Error) => void) {
    this.done = done;
    this.fail = fail;
  }
}

/** One stream: bytes in (read, readSome) and out (write), closed by either side. */
export class YamuxStream implements Sink, Source {
  readonly id: number;
  private session: YamuxSession;
  readonly incoming: ByteQueue = new ByteQueue();
  private sendWindow: number = WINDOW;
  private unacked: number = 0;
  private windowWaiters: Pending[] = [];
  private closed: boolean = false;
  private remoteClosed: boolean = false;
  reset: boolean = false;

  constructor(session: YamuxSession, id: number) {
    this.session = session;
    this.id = id;
  }

  /** Exactly n bytes (the peer's window grows back as they are read). */
  async read(n: number): Promise<Uint8Array> {
    const b = await this.incoming.read(n);
    this.consumed(b.length);
    return b;
  }

  async readSome(): Promise<Uint8Array> {
    const b = await this.incoming.readSome();
    this.consumed(b.length);
    return b;
  }

  private consumed(n: number): void {
    this.unacked += n;
    if (this.unacked >= WINDOW / 2 && !this.reset && !this.remoteClosed) {
      const delta = this.unacked;
      this.unacked = 0;
      void this.session.send(header(TYPE_WINDOW, 0, this.id, delta), new Uint8Array(0)).catch(() => {});
    }
  }

  async write(b: Uint8Array): Promise<void> {
    let at = 0;
    while (at < b.length) {
      if (this.closed || this.reset) throw new Error("yamux: stream closed");
      if (this.sendWindow === 0) {
        await new Promise<void>((done: () => void) => { this.windowWaiters.push(new Pending(done)); });
        continue;
      }
      const n = Math.min(b.length - at, this.sendWindow, CHUNK);
      this.sendWindow -= n;
      await this.session.send(header(TYPE_DATA, 0, this.id, n), b.subarray(at, at + n));
      at += n;
    }
  }

  /** This side is done writing (FIN). */
  close(): void {
    if (this.closed) return;
    this.closed = true;
    const w = this.windowWaiters;
    this.windowWaiters = [];
    for (const p of w) p.done();
    if (this.remoteClosed || this.reset) this.session.forgetStream(this.id);
    void this.session.send(header(TYPE_WINDOW, FIN, this.id, 0), new Uint8Array(0)).catch(() => {});
  }

  isLocalClosed(): boolean {
    return this.closed;
  }

  grow(delta: number): void {
    this.sendWindow += delta;
    const w = this.windowWaiters;
    this.windowWaiters = [];
    for (const p of w) p.done();
  }

  end(why: Error, reset: boolean): void {
    this.remoteClosed = true;
    this.reset = this.reset || reset;
    this.incoming.end(why);
    if (reset) {
      const w = this.windowWaiters;
      this.windowWaiters = [];
      for (const p of w) p.done();
    }
  }
}

/** The client side of a yamux session over a byte stream (in: the queue it reads; out: the sink it writes). */
export class YamuxSession {
  private input: ByteQueue;
  private output: Sink;
  private nextId: number = 1;
  private streams: Map<number, YamuxStream> = new Map<number, YamuxStream>();
  private pings: Map<number, PendingPing> = new Map<number, PendingPing>();
  private nextPing: number = 1;
  private writing: Promise<void> = Promise.resolve();
  private ended: Error | null = null;
  /** Called once when the session ends (the peer's GoAway, a broken connection, or close()). */
  onEnd: (why: Error) => void = (why: Error) => {};

  constructor(input: ByteQueue, output: Sink) {
    this.input = input;
    this.output = output;
    void this.readLoop();
  }

  isClosed(): boolean {
    return this.ended !== null;
  }

  /** Writes a frame after those before it (frames never interleave). */
  send(head: Uint8Array, body: Uint8Array): Promise<void> {
    const next = this.writing.then(async () => {
      if (this.ended !== null) throw this.ended;
      const f = new Uint8Array(12 + body.length);
      f.set(head, 0);
      f.set(body, 12);
      await this.output.write(f);
    });
    this.writing = next.catch(() => {});
    return next;
  }

  forgetStream(id: number): void {
    this.streams.delete(id);
  }

  /** A new stream (SYN sent; data may follow at once). */
  async open(): Promise<YamuxStream> {
    if (this.ended !== null) throw this.ended;
    const id = this.nextId;
    this.nextId += 2;
    const s = new YamuxStream(this, id);
    this.streams.set(id, s);
    await this.send(header(TYPE_WINDOW, SYN, id, 0), new Uint8Array(0));
    return s;
  }

  /** A round trip to the relay, in milliseconds; rejects once timeoutMs pass without the answer. */
  ping(timeoutMs: number): Promise<number> {
    if (this.ended !== null) return Promise.reject(this.ended);
    const id = this.nextPing++;
    const start = Date.now();
    return new Promise<number>((done: (ms: number) => void, fail: (e: Error) => void) => {
      const timer = setTimeout(() => {
        this.pings.delete(id);
        fail(new Error("yamux: ping timed out"));
      }, timeoutMs);
      this.pings.set(id, new PendingPing(() => {
        clearTimeout(timer);
        done(Date.now() - start);
      }, (e: Error) => {
        clearTimeout(timer);
        fail(e);
      }));
      this.send(header(TYPE_PING, SYN, 0, id), new Uint8Array(0)).catch((e: Error) => {
        clearTimeout(timer);
        this.pings.delete(id);
        fail(e);
      });
    });
  }

  close(): void {
    if (this.ended !== null) return;
    const goaway = header(TYPE_GOAWAY, 0, 0, 0);
    const next = this.writing.then(async () => {
      try {
        await this.output.write(goaway);
      } catch (e) {
        // ignore write failure while closing
      } finally {
        this.output.close();
      }
    });
    this.writing = next.catch(() => {});
    this.finish(new Error("yamux: session closed"), false);
  }

  private finish(why: Error, closeOutput: boolean = true): void {
    if (this.ended !== null) return;
    this.ended = why;
    this.streams.forEach((s: YamuxStream) => { s.end(why, true); });
    this.streams.clear();
    this.pings.forEach((p: PendingPing) => { p.fail(why); });
    this.pings.clear();
    if (closeOutput) this.output.close();
    this.onEnd(why);
  }

  private async readLoop(): Promise<void> {
    try {
      for (;;) {
        const h = await this.input.read(12);
        if (h[0] !== 0) throw new Error("yamux: version " + h[0]);
        const type = h[1];
        const flags = (h[2] << 8) | h[3];
        const id = u32(h, 4);
        const length = u32(h, 8);
        if (type === TYPE_PING) {
          if ((flags & SYN) !== 0) void this.send(header(TYPE_PING, ACK, 0, length), new Uint8Array(0)).catch(() => {});
          else {
            const p = this.pings.get(length);
            if (p !== undefined) {
              this.pings.delete(length);
              p.done();
            }
          }
          continue;
        }
        if (type === TYPE_GOAWAY) {
          this.finish(new Error("yamux: the relay went away (" + length + ")"));
          return;
        }
        const body = type === TYPE_DATA && length > 0 ? await this.input.read(length) : new Uint8Array(0);
        if (type !== TYPE_DATA && type !== TYPE_WINDOW) throw new Error("yamux: frame type " + type);
        const s = this.streams.get(id);
        if ((flags & SYN) !== 0 && s === undefined) {
          // The relay opened a stream: this side takes none.
          void this.send(header(TYPE_WINDOW, RST, id, 0), new Uint8Array(0)).catch(() => {});
          continue;
        }
        if (s === undefined) continue;
        if (type === TYPE_WINDOW && length > 0) s.grow(length);
        if (body.length > 0) s.incoming.push(body);
        if ((flags & RST) !== 0) {
          this.streams.delete(id);
          s.end(new Error("yamux: stream reset"), true);
        } else if ((flags & FIN) !== 0) {
          s.end(new Error("EOF"), false);
          if (s.isLocalClosed()) this.streams.delete(id);
        }
      }
    } catch (e) {
      this.finish(e instanceof Error ? e : new Error("yamux: " + e));
    }
  }
}
