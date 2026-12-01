// An HTTP/2 client over one byte stream (RFC 9113; PORT-SPEC M6), as the owner role needs it: the relay's control
// stream (plaintext, prior knowledge) and a machine's tunnel (inside TLS). Requests one after another or at once on
// their own streams, response headers, the body as it comes, trailers; flow control both ways; PING, GOAWAY,
// RST_STREAM. No server push (SETTINGS_ENABLE_PUSH 0), no priorities.

import { concat, utf8 } from "./bytes";
import { Header, HpackDecoder, hpackEncode } from "./hpack";
import { ByteQueue } from "./stream";
import type { Sink } from "./stream";

/** Where an HTTP/2 connection's bytes come from (a yamux stream, a TLS connection). */
export interface Source {
  read(n: number): Promise<Uint8Array>;
}

const DATA = 0;
const HEADERS = 1;
const RST_STREAM = 3;
const SETTINGS = 4;
const PUSH_PROMISE = 5;
const PING = 6;
const GOAWAY = 7;
const WINDOW_UPDATE = 8;
const CONTINUATION = 9;
const END_STREAM = 1;
const ACK = 1;
const END_HEADERS = 4;
const PADDED = 8;
const PRIORITY = 0x20;

const PREFACE = utf8("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
/** The window this side gives each stream and the connection: large, so a slow reader rarely stalls a sender. */
const WINDOW = 4 * 1024 * 1024;

function frameHeader(length: number, type: number, flags: number, id: number): Uint8Array {
  return new Uint8Array([(length >>> 16) & 255, (length >>> 8) & 255, length & 255, type, flags,
    (id >>> 24) & 127, (id >>> 16) & 255, (id >>> 8) & 255, id & 255]);
}

function u32(b: Uint8Array, at: number): number {
  return ((b[at] << 24) | (b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3]) >>> 0;
}

class Waiting {
  done: () => void;
  constructor(done: () => void) {
    this.done = done;
  }
}

/** A response: its status and headers, then its body as it comes (data), then its trailers. */
export class H2Response {
  status: number = 0;
  headers: Header[] = [];
  trailers: Header[] = [];
  readonly data: ByteQueue = new ByteQueue();

  header(name: string): string {
    for (const h of this.headers) if (h.name === name) return h.value;
    return "";
  }
  trailer(name: string): string {
    for (const h of this.trailers) if (h.name === name) return h.value;
    return "";
  }
}

class Call {
  readonly id: number;
  readonly response: H2Response = new H2Response();
  gotHeaders: boolean = false;
  headersDone: (r: H2Response) => void = (r: H2Response) => {};
  headersFailed: (e: Error) => void = (e: Error) => {};
  sendWindow: number;
  waiters: Waiting[] = [];
  finished: boolean = false;

  constructor(id: number, sendWindow: number) {
    this.id = id;
    this.sendWindow = sendWindow;
  }

  fail(e: Error): void {
    this.finished = true;
    this.headersFailed(e);
    this.response.data.end(e);
    const w = this.waiters;
    this.waiters = [];
    for (const x of w) x.done();
  }
}

/** The client side of one HTTP/2 connection. */
export class H2Client {
  private input: Source;
  private output: Sink;
  private nextId: number = 1;
  private calls: Map<number, Call> = new Map<number, Call>();
  private hpack: HpackDecoder = new HpackDecoder();
  private peerWindow: number = 65535;
  private peerInitial: number = 65535;
  private peerMaxFrame: number = 16384;
  private connWaiters: Waiting[] = [];
  private writing: Promise<void> = Promise.resolve();
  private ended: Error | null = null;
  private pings: Map<number, Waiting> = new Map<number, Waiting>();
  private nextPing: number = 1;
  /** Called once when the connection ends (GOAWAY, a broken stream, close()). */
  onEnd: (why: Error) => void = (why: Error) => {};

  constructor(input: Source, output: Sink) {
    this.input = input;
    this.output = output;
  }

  /** Writes the preface and this side's settings, and starts reading. */
  async start(): Promise<void> {
    const settings = new Uint8Array([0, 2, 0, 0, 0, 0, 0, 4, (WINDOW >>> 24) & 255, (WINDOW >>> 16) & 255, (WINDOW >>> 8) & 255, WINDOW & 255]);
    const grow = WINDOW - 65535;
    await this.send(concat([PREFACE, frameHeader(settings.length, SETTINGS, 0, 0), settings,
      frameHeader(4, WINDOW_UPDATE, 0, 0), new Uint8Array([(grow >>> 24) & 127, (grow >>> 16) & 255, (grow >>> 8) & 255, grow & 255])]));
    void this.readLoop();
  }

  isClosed(): boolean {
    return this.ended !== null;
  }

  private send(b: Uint8Array): Promise<void> {
    const next = this.writing.then(async () => {
      if (this.ended !== null) throw this.ended;
      await this.output.write(b);
    });
    this.writing = next.catch(() => {});
    return next;
  }

  /**
   * Starts a request: its headers (":method", ":path", ":scheme", ":authority" first, then the rest) and its whole
   * body; the response's headers when they come. The body follows on response.data.
   */
  async request(headers: Header[], body: Uint8Array): Promise<H2Response> {
    if (this.ended !== null) throw this.ended;
    const id = this.nextId;
    this.nextId += 2;
    const call = new Call(id, this.peerInitial);
    this.calls.set(id, call);
    const got = new Promise<H2Response>((done: (r: H2Response) => void, fail: (e: Error) => void) => {
      call.headersDone = done;
      call.headersFailed = fail;
    });
    const block = hpackEncode(headers);
    if (block.length > this.peerMaxFrame) throw new Error("h2: headers too large");
    await this.send(concat([frameHeader(block.length, HEADERS, END_HEADERS | (body.length === 0 ? END_STREAM : 0), id), block]));
    let at = 0;
    while (at < body.length) {
      if (call.finished) break;
      const room = Math.min(call.sendWindow, this.peerWindow, this.peerMaxFrame);
      if (room <= 0) {
        await new Promise<void>((done: () => void) => {
          const w = new Waiting(done);
          call.waiters.push(w);
          this.connWaiters.push(w);
        });
        continue;
      }
      const n = Math.min(room, body.length - at);
      call.sendWindow -= n;
      this.peerWindow -= n;
      const last = at + n === body.length;
      await this.send(concat([frameHeader(n, DATA, last ? END_STREAM : 0, id), body.subarray(at, at + n)]));
      at += n;
    }
    return got;
  }

  /** A round trip to the server, in milliseconds; rejects once timeoutMs pass without the answer. */
  ping(timeoutMs: number): Promise<number> {
    const n = this.nextPing++;
    const start = Date.now();
    const opaque = new Uint8Array(8);
    opaque[4] = (n >>> 24) & 255; opaque[5] = (n >>> 16) & 255; opaque[6] = (n >>> 8) & 255; opaque[7] = n & 255;
    return new Promise<number>((done: (ms: number) => void, fail: (e: Error) => void) => {
      const timer = setTimeout(() => {
        this.pings.delete(n);
        fail(new Error("h2: ping timed out"));
      }, timeoutMs);
      this.pings.set(n, new Waiting(() => {
        clearTimeout(timer);
        done(Date.now() - start);
      }));
      this.send(concat([frameHeader(8, PING, 0, 0), opaque])).catch((e: Error) => {
        clearTimeout(timer);
        fail(e);
      });
    });
  }

  /** Stops a request (RST_STREAM CANCEL). */
  cancel(r: H2Response): void {
    this.calls.forEach((c: Call, id: number) => {
      if (c.response === r && !c.finished) {
        c.fail(new Error("h2: cancelled"));
        this.calls.delete(id);
        void this.send(concat([frameHeader(4, RST_STREAM, 0, id), new Uint8Array([0, 0, 0, 8])])).catch(() => {});
      }
    });
  }

  close(): void {
    if (this.ended !== null) return;
    void this.send(concat([frameHeader(8, GOAWAY, 0, 0), new Uint8Array(8)])).catch(() => {});
    this.finish(new Error("h2: connection closed"));
  }

  private finish(why: Error): void {
    if (this.ended !== null) return;
    this.ended = why;
    this.calls.forEach((c: Call) => { c.fail(why); });
    this.calls.clear();
    const w = this.connWaiters;
    this.connWaiters = [];
    for (const x of w) x.done();
    this.output.close();
    this.onEnd(why);
  }

  private grantedConnection(n: number): void {
    this.peerWindow += n;
    const w = this.connWaiters;
    this.connWaiters = [];
    for (const x of w) x.done();
  }

  private async readLoop(): Promise<void> {
    let block: Uint8Array[] = [];
    let blockId = 0;
    let blockEnd = false;
    try {
      for (;;) {
        const h = await this.input.read(9);
        const length = (h[0] << 16) | (h[1] << 8) | h[2];
        const type = h[3];
        const flags = h[4];
        const id = u32(h, 5) & 0x7fffffff;
        let payload = length > 0 ? await this.input.read(length) : new Uint8Array(0);
        if ((type === DATA || type === HEADERS) && (flags & PADDED) !== 0) {
          const pad = payload[0];
          payload = payload.subarray(1, payload.length - pad);
        }
        if (type === HEADERS && (flags & PRIORITY) !== 0) payload = payload.subarray(5);
        switch (type) {
          case SETTINGS:
            if ((flags & ACK) === 0) {
              for (let i = 0; i + 6 <= payload.length; i += 6) {
                const key = (payload[i] << 8) | payload[i + 1];
                const v = u32(payload, i + 2);
                if (key === 4) {
                  const delta = v - this.peerInitial;
                  this.peerInitial = v;
                  this.calls.forEach((c: Call) => { c.sendWindow += delta; });
                } else if (key === 5) this.peerMaxFrame = v;
              }
              await this.send(frameHeader(0, SETTINGS, ACK, 0));
              this.grantedConnection(0);
            }
            break;
          case PING:
            if ((flags & ACK) === 0) await this.send(concat([frameHeader(8, PING, ACK, 0), payload]));
            else {
              const n = u32(payload, 4);
              const p = this.pings.get(n);
              if (p !== undefined) {
                this.pings.delete(n);
                p.done();
              }
            }
            break;
          case WINDOW_UPDATE: {
            const n = u32(payload, 0) & 0x7fffffff;
            if (id === 0) this.grantedConnection(n);
            else {
              const c = this.calls.get(id);
              if (c !== undefined) {
                c.sendWindow += n;
                const w = c.waiters;
                c.waiters = [];
                for (const x of w) x.done();
              }
            }
            break;
          }
          case GOAWAY:
            this.finish(new Error("h2: the server went away (error " + u32(payload, 4) + ")"));
            return;
          case RST_STREAM: {
            const c = this.calls.get(id);
            if (c !== undefined) {
              this.calls.delete(id);
              c.fail(new Error("h2: stream reset (error " + u32(payload, 0) + ")"));
            }
            break;
          }
          case PUSH_PROMISE:
            throw new Error("h2: a push the client did not allow");
          case HEADERS:
          case CONTINUATION:
            if (type === HEADERS) {
              block = [payload];
              blockId = id;
              blockEnd = (flags & END_STREAM) !== 0;
            } else {
              if (id !== blockId) throw new Error("h2: CONTINUATION of another stream");
              block.push(payload);
            }
            if ((flags & END_HEADERS) !== 0) {
              const headers = this.hpack.decode(concat(block));
              block = [];
              this.headers(blockId, headers, blockEnd);
            }
            break;
          case DATA: {
            const c = this.calls.get(id);
            if (length > 0) {
              // Read at once into the call's queue: the windows grow back at once.
              const grant: Uint8Array[] = [frameHeader(4, WINDOW_UPDATE, 0, 0), u32bytes(length)];
              if (c !== undefined && (flags & END_STREAM) === 0) {
                grant.push(frameHeader(4, WINDOW_UPDATE, 0, id));
                grant.push(u32bytes(length));
              }
              await this.send(concat(grant));
            }
            if (c !== undefined) {
              c.response.data.push(payload);
              if ((flags & END_STREAM) !== 0) this.ended1(id, c);
            }
            break;
          }
          default:
            break; // PRIORITY and unknown frames are ignored, as RFC 9113 asks
        }
      }
    } catch (e) {
      this.finish(e instanceof Error ? e : new Error("h2: connection broken"));
    }
  }

  private headers(id: number, headers: Header[], end: boolean): void {
    const c = this.calls.get(id);
    if (c === undefined) return;
    if (!c.gotHeaders) {
      c.gotHeaders = true;
      for (const h of headers) {
        if (h.name === ":status") c.response.status = parseInt(h.value, 10);
        else c.response.headers.push(h);
      }
      c.headersDone(c.response);
    } else {
      c.response.trailers = headers;
    }
    if (end) this.ended1(id, c);
  }

  private ended1(id: number, c: Call): void {
    this.calls.delete(id);
    c.finished = true;
    c.response.data.end(new Error("EOF"));
  }
}

function u32bytes(n: number): Uint8Array {
  return new Uint8Array([(n >>> 24) & 127, (n >>> 16) & 255, (n >>> 8) & 255, n & 255]);
}
