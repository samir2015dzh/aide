// Logging in to the owner's relay and connecting to it (PORT-SPEC §1.4, §2.1–2.3): the public Connect calls over
// HTTP (LogIn, SetUp), the WebSocket that becomes one byte stream, the admission handshake on it, and the yamux
// session after. HTTP and WebSocket are the platform's (interfaces below): Node's in the tests, HarmonyOS's in the app.

import { base64Decode, concat, equal, fromUtf8, ProtoReader, truncateUtf16Safe, utf8, WIRE_BYTES } from "./bytes";
import type { Crypto, DeviceKey } from "./crypto";
import { RootChain, Signed, Trust } from "./identity";
import { Challenge, deviceCredentials, hello, HelloResult, Joiner, logInRequest, LogInResponse, ROLE_OWNER, setUpRequest, STREAM_CONTROL, streamHeader } from "./relaymsg";
import { ByteQueue, frame, readFrame } from "./stream";
import type { Sink } from "./stream";
import { YamuxSession } from "./yamux";
import type { YamuxStream } from "./yamux";

export class HttpReply {
  status: number = 0;
  body: Uint8Array = new Uint8Array(0);
}

/** POSTs bytes (the platform's HTTP client). */
export interface Http {
  post(url: string, contentType: string, body: Uint8Array): Promise<HttpReply>;
}

/** A WebSocket's binary messages, as they come. */
export interface WsHandlers {
  data(b: Uint8Array): void;
  closed(why: string): void;
}

/** The platform's WebSocket: dials url with the subprotocol, sends binary messages. */
export interface WsDialer {
  dial(url: string, protocol: string, h: WsHandlers): Promise<Sink>;
}

/** A Connect error: its code ("permission_denied", "unavailable"…) and message, as the server put them. */
export class ConnectError extends Error {
  code: string;
  /** Why, as a key the screens map to their words (the Go side's reason detail: "not_set_up", "no_host_online"…). */
  reason: string;
  /** Arguments accompanying reason (ErrorReason.args). */
  args: Map<string, string>;
  constructor(code: string, message: string, reason: string = "", args: Map<string, string> = new Map<string, string>()) {
    super(message);
    this.code = code;
    this.reason = reason;
    this.args = args;
  }
}

export class WireErrorDetail {
  type: string = "";
  value: string = "";
}

export class WireError {
  code: string = "";
  message: string = "";
  details: WireErrorDetail[] | undefined = undefined;
}

class DecodedReason {
  reason: string = "";
  args: Map<string, string> = new Map<string, string>();
}

function decodeErrorReason(b: Uint8Array): DecodedReason {
  const out = new DecodedReason();
  const r = new ProtoReader(b);
  while (r.next()) {
    if (r.field === 1 && r.wire === WIRE_BYTES) {
      out.reason = r.string();
    } else if (r.field === 2 && r.wire === WIRE_BYTES) {
      const er = new ProtoReader(r.bytes());
      let k = "";
      let v = "";
      while (er.next()) {
        if (er.field === 1 && er.wire === WIRE_BYTES) k = er.string();
        else if (er.field === 2 && er.wire === WIRE_BYTES) v = er.string();
        else er.skip();
      }
      if (k !== "") out.args.set(k, v);
    } else {
      r.skip();
    }
  }
  return out;
}

/** Builds a ConnectError from a decoded Connect wire error object, extracting any ErrorReason detail. */
export function connectErrorFromWire(w: WireError, fallbackCode: string, fallbackMessage: string): ConnectError {
  let reason = "";
  let args = new Map<string, string>();
  const details = w.details;
  if (details !== undefined && details !== null) {
    for (let i = 0; i < details.length; i++) {
      const d = details[i];
      if (d === null || d === undefined || d.type === undefined || d.type === null) continue;
      if (d.type === "aide.local.v1.ErrorReason" || d.type.endsWith("/aide.local.v1.ErrorReason")) {
        if (d.value !== undefined && d.value !== "") {
          try {
            const parsed = decodeErrorReason(base64Decode(d.value));
            if (parsed.reason !== "") {
              reason = parsed.reason;
              args = parsed.args;
              break;
            }
          } catch (e) {
            // ignore malformed error detail
          }
        }
      }
    }
  }
  return new ConnectError(w.code || fallbackCode, w.message || fallbackMessage, reason, args);
}

/** Parses a Connect HTTP error response body into a ConnectError with ErrorReason details if present. */
export function parseConnectError(body: Uint8Array, status: number): ConnectError {
  const fallbackCode = status === 404 ? "unimplemented" : "unknown";
  const fallbackMessage = "HTTP " + status;
  try {
    const w = JSON.parse(fromUtf8(body)) as WireError;
    if (w !== null && w !== undefined && w.code) return connectErrorFromWire(w, fallbackCode, fallbackMessage);
  } catch (e) {
    // not Connect's JSON: said by its HTTP status
  }
  return new ConnectError(fallbackCode, fallbackMessage);
}

/** A Connect unary call with protobuf bodies (application/proto). */
export async function connectUnary(http: Http, base: string, service: string, method: string, body: Uint8Array): Promise<Uint8Array> {
  let r: HttpReply;
  try {
    r = await http.post(`${base.replace(/\/+$/, "")}/${service}/${method}`, "application/proto", body);
  } catch (e) {
    throw new ConnectError("unavailable", e instanceof Error ? e.message : "unreachable");
  }
  if (r.status === 200) return r.body;
  throw parseConnectError(r.body, r.status);
}

/** What this device keeps once logged in (owner.go saveIdentity): who the owner is, the chain, its cert. */
export class Identity {
  ownerId: string = "";
  relayUrl: string = "";
  account: string = "";
  rootChain: RootChain = new RootChain();
  deviceCert: Signed = new Signed();
}

/** A server address as people type it (connaddr.Server): a scheme added (http for an IP, https for a name), a path dropped. */
export function serverUrl(typed: string): string {
  let s = typed.trim();
  const at = s.indexOf("/o_");
  if (at > 0) s = s.substring(0, at);
  s = s.replace(/\/+$/, "");
  if (s.startsWith("http://") || s.startsWith("https://")) return s;
  const authority = s.split("/")[0];
  let isIpOrLocal = false;
  if (authority.startsWith("[")) {
    isIpOrLocal = true;
  } else {
    const firstColon = authority.indexOf(":");
    const lastColon = authority.lastIndexOf(":");
    if (firstColon !== -1 && firstColon !== lastColon) {
      isIpOrLocal = true;
      s = "[" + authority + "]" + s.substring(authority.length);
    } else {
      const host = firstColon >= 0 ? authority.substring(0, firstColon) : authority;
      isIpOrLocal = /^[0-9.]+$/.test(host) || host === "localhost";
    }
  }
  return (isIpOrLocal ? "http://" : "https://") + s;
}

const PUBLIC = "aide.relay.v1.RelayPublicService";
const CONNECT_TIMEOUT = 15000;

/**
 * Logs this device in to the owner's server (LogIn), or sets a new one up with its setup code (SetUp): the server
 * signs the device's key at once. What comes back is checked as the Go side checks it (machine.CheckLogIn): the
 * chain is the owner's, the cert is signed by a current root key, and it is for this device's key.
 */
export async function logIn(c: Crypto, http: Http, typedServer: string, key: DeviceKey, account: string, password: string,
  label: string, platform: string, setupCode: string): Promise<Identity> {
  const base = serverUrl(typedServer);
  const j = new Joiner();
  j.publicKey = key.spki();
  j.label = truncateUtf16Safe(label, 100);
  j.platform = truncateUtf16Safe(platform, 40);
  j.hostname = truncateUtf16Safe(label, 255);
  const body = setupCode === "" ? logInRequest(account, password, j) : setUpRequest(setupCode, account, password, j);
  const res = LogInResponse.decode(await connectUnary(http, base, PUBLIC, setupCode === "" ? "LogIn" : "SetUp", body));
  const t = new Trust(c, res.ownerId);
  await t.acceptRootChain(res.rootChain);
  const d = await t.verifyDeviceCert(res.credential);
  if (!equal(d.devicePublicKey, key.spki())) throw new Error("the server signed another key than this device's");
  const id = new Identity();
  id.ownerId = res.ownerId;
  id.relayUrl = base;
  id.account = res.account || account;
  id.rootChain = t.rootChain();
  id.deviceCert = res.credential;
  return id;
}

/** "hermesh-admit-v1\0" relay id "\0" nonce 0x00 role (pkg/transport AdmitMessage). */
export function admitMessage(relayId: string, nonce: Uint8Array, role: number): Uint8Array {
  return concat([utf8("hermesh-admit-v1\u0000" + relayId + "\u0000"), nonce, new Uint8Array([0, role])]);
}

/** The relay's WebSocket URL (http→ws, https→wss, /v1/connect). */
export function connectUrl(relayUrl: string): string {
  return relayUrl.replace(/^http/, "ws").replace(/\/+$/, "") + "/v1/connect";
}

/** A connection to the owner's relay: admitted, its yamux session up. */
export class RelayConnection {
  readonly session: YamuxSession;

  constructor(session: YamuxSession, _sink: Sink) {
    this.session = session;
  }

  /** A stream to the relay's control service (StreamHeader CONTROL, then HTTP/2 on it). */
  async control(): Promise<YamuxStream> {
    const s = await this.session.open();
    await s.write(frame(streamHeader(STREAM_CONTROL, "")));
    return s;
  }

  close(): void {
    this.session.close();
  }
}

function connectTimeoutError(): Error {
  return new ConnectError("deadline_exceeded", "relay connect timed out");
}

/**
 * Dials the relay and is admitted as the owner's device (Challenge → Hello with the device's credentials and its
 * proof → HelloResult), then runs yamux over the same bytes. A refusal says why, as the relay put it.
 */
export function connect(key: DeviceKey, ws: WsDialer, id: Identity, timeoutMs: number = CONNECT_TIMEOUT): Promise<RelayConnection> {
  return new Promise<RelayConnection>((done: (v: RelayConnection) => void, fail: (e: Error) => void) => {
    const q = new ByteQueue();
    let sink: Sink | null = null;
    let settled = false;
    const finishErr = (e: Error): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (sink !== null) sink.close();
      fail(e);
    };
    const timer = setTimeout(() => {
      const err = connectTimeoutError();
      q.end(err);
      finishErr(err);
    }, timeoutMs);
    const run = async (): Promise<void> => {
      const dialed = await ws.dial(connectUrl(id.relayUrl), "aide.v1", new Dialed(q));
      if (settled) {
        dialed.close();
        return;
      }
      sink = dialed;
      const ch = Challenge.decode(await readFrame(q));
      const proof = await key.sign(admitMessage(ch.relayId, ch.nonce, ROLE_OWNER));
      await dialed.write(frame(hello(deviceCredentials(id.rootChain, id.deviceCert), proof)));
      const res = HelloResult.decode(await readFrame(q));
      if (!res.ok) throw new ConnectError("permission_denied", "the relay refused this device: " + res.error);
      if (settled) {
        dialed.close();
        return;
      }
      settled = true;
      clearTimeout(timer);
      done(new RelayConnection(new YamuxSession(q, dialed), dialed));
    };
    run().catch((e: Error) => {
      finishErr(e instanceof Error ? e : new Error("admission failed"));
    });
  });
}

class Dialed implements WsHandlers {
  private q: ByteQueue;
  constructor(q: ByteQueue) {
    this.q = q;
  }
  data(b: Uint8Array): void {
    this.q.push(b);
  }
  closed(why: string): void {
    this.q.end(new Error("the relay connection closed: " + why));
  }
}
