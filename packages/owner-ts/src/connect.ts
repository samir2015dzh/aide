// Connect (connectrpc.com) over the library's HTTP/2 (PORT-SPEC M8): unary calls with protobuf bodies, and server
// streams of enveloped messages ending with the end-of-stream message, as connect-go serves them.

import { concat, fromUtf8 } from "./bytes";
import { H2Client, H2Response } from "./h2";
import { Header } from "./hpack";
import { ByteQueue } from "./stream";
import { ConnectError } from "./relay";

class WireError {
  code: string = "";
  message: string = "";
}

class EndStream {
  error: WireError | null = null;
}

function errorOf(body: Uint8Array, status: number): ConnectError {
  try {
    const w = JSON.parse(fromUtf8(body)) as WireError;
    if (w.code) return new ConnectError(w.code, w.message || "");
  } catch (e) {
    // not Connect's JSON: said by its HTTP status
  }
  return new ConnectError(status === 404 ? "unimplemented" : "unknown", "HTTP " + status);
}

/** All of a body, until its end. */
export async function readAll(q: ByteQueue): Promise<Uint8Array> {
  const parts: Uint8Array[] = [];
  for (;;) {
    try {
      parts.push(await q.readSome());
    } catch (e) {
      if (e instanceof Error && e.message === "EOF") return concat(parts);
      throw e instanceof Error ? e : new Error("connect: body broken");
    }
  }
}

function requestHeaders(authority: string, path: string, contentType: string): Header[] {
  return [new Header(":method", "POST"), new Header(":scheme", "https"), new Header(":authority", authority),
    new Header(":path", path), new Header("content-type", contentType), new Header("connect-protocol-version", "1")];
}

/** One call: the request's bytes, the answer's (a Connect error as ConnectError). */
export async function unary(h2: H2Client, authority: string, service: string, method: string, body: Uint8Array): Promise<Uint8Array> {
  const r = await h2.request(requestHeaders(authority, `/${service}/${method}`, "application/proto"), body);
  const out = await readAll(r.data);
  if (r.status !== 200) throw errorOf(out, r.status);
  return out;
}

/** A server stream's messages, one by one (next() null at its end); a Connect error ends it as ConnectError. */
export class ServerStream {
  private q: ByteQueue;
  private h2: H2Client;
  private r: H2Response;
  private status: number;

  constructor(h2: H2Client, r: H2Response) {
    this.h2 = h2;
    this.r = r;
    this.q = r.data;
    this.status = r.status;
  }

  /** Stops the stream (its next() then fails). */
  cancel(): void {
    this.h2.cancel(this.r);
  }

  async next(): Promise<Uint8Array | null> {
    if (this.status !== 200) throw errorOf(await readAll(this.q), this.status);
    let head: Uint8Array;
    try {
      head = await this.q.read(5);
    } catch (e) {
      if (e instanceof Error && e.message === "EOF") throw new ConnectError("unavailable", "the stream ended without its end message");
      throw e instanceof Error ? e : new Error("connect: stream broken");
    }
    const n = ((head[1] << 24) | (head[2] << 16) | (head[3] << 8) | head[4]) >>> 0;
    const body = await this.q.read(n);
    if ((head[0] & 2) !== 0) {
      const end = JSON.parse(fromUtf8(body)) as EndStream;
      if (end.error !== null && end.error !== undefined && end.error.code) throw new ConnectError(end.error.code, end.error.message || "");
      return null;
    }
    return body;
  }
}

/** Starts a server stream with one request message. */
export async function serverStream(h2: H2Client, authority: string, service: string, method: string, body: Uint8Array): Promise<ServerStream> {
  const env = new Uint8Array(5 + body.length);
  env[1] = (body.length >>> 24) & 255; env[2] = (body.length >>> 16) & 255; env[3] = (body.length >>> 8) & 255; env[4] = body.length & 255;
  env.set(body, 5);
  const r = await h2.request(requestHeaders(authority, `/${service}/${method}`, "application/connect+proto"), env);
  return new ServerStream(h2, r);
}
