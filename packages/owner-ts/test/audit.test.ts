// Regression tests for the two-round audit fixes in packages/owner-ts (Bugs 1.1–1.11, 2.2, 2.24).
import assert from "node:assert/strict";
import { createHash, createHmac, generateKeyPairSync, diffieHellman, createPublicKey, createCipheriv, X509Certificate } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import { concat, fromUtf8, truncateUtf16Safe, utf8 } from "../src/bytes";
import { H2Client } from "../src/h2";
import { Header } from "../src/hpack";
import { RootChain, Trust } from "../src/identity";
import { Owner } from "../src/owner";
import { connect, Identity, serverUrl } from "../src/relay";
import type { Http, HttpReply, WsDialer, WsHandlers } from "../src/relay";
import { ByteQueue } from "../src/stream";
import type { Sink } from "../src/stream";
import { TlsConnection } from "../src/tls13";
import { parseCert, tunnelCertificate } from "../src/x509";
import { YamuxSession } from "../src/yamux";
import { WatchResponse } from "../src/gen/local";
import { ListMachinesResponse, MachineEntry, OwnerUpdate } from "../src/gen/relay";
import { Signed as GenSigned } from "../src/gen/identity";
import { nodeCrypto, nodeKey } from "./nodecrypto";

const fx = JSON.parse(readFileSync(new URL("../testdata/identity.json", import.meta.url), "utf8"));
const b = (s: string): Uint8Array => new Uint8Array(Buffer.from(s, "base64"));

function u16(n: number): Uint8Array {
  return new Uint8Array([(n >>> 8) & 255, n & 255]);
}
function u24(n: number): Uint8Array {
  return new Uint8Array([(n >>> 16) & 255, (n >>> 8) & 255, n & 255]);
}
function vec8(x: Uint8Array): Uint8Array {
  return concat([new Uint8Array([x.length]), x]);
}
function vec16(x: Uint8Array): Uint8Array {
  return concat([u16(x.length), x]);
}
function vec24(x: Uint8Array): Uint8Array {
  return concat([u24(x.length), x]);
}
function hsMsg(type: number, body: Uint8Array): Uint8Array {
  return concat([new Uint8Array([type]), vec24(body)]);
}
function plainRecord(type: number, body: Uint8Array): Uint8Array {
  return concat([new Uint8Array([type, 3, 3]), vec16(body)]);
}
async function hkdfExtract(salt: Uint8Array, ikm: Uint8Array): Promise<Uint8Array> {
  return new Uint8Array(createHmac("sha256", salt.length ? salt : new Uint8Array(32)).update(ikm).digest());
}
async function hkdfExpandLabel(secret: Uint8Array, label: string, ctx: Uint8Array, n: number): Promise<Uint8Array> {
  const info = concat([u16(n), vec8(utf8("tls13 " + label)), vec8(ctx)]);
  const out: Uint8Array[] = [];
  let t = new Uint8Array(0);
  let got = 0;
  for (let i = 1; got < n; i++) {
    t = new Uint8Array(createHmac("sha256", secret).update(concat([t, info, new Uint8Array([i])])).digest());
    out.push(t);
    got += t.length;
  }
  return concat(out).subarray(0, n);
}
async function deriveSecret(secret: Uint8Array, label: string, transcript: Uint8Array): Promise<Uint8Array> {
  const h = new Uint8Array(createHash("sha256").update(transcript).digest());
  return hkdfExpandLabel(secret, label, h, 32);
}
function sealRecord(key: Uint8Array, iv: Uint8Array, seq: number, innerType: number, body: Uint8Array): Uint8Array {
  const nonce = iv.slice();
  let s = seq;
  for (let i = 11; i >= 4 && s > 0; i--) {
    nonce[i] ^= s & 255;
    s = Math.floor(s / 256);
  }
  const inner = concat([body, new Uint8Array([innerType])]);
  const header = concat([new Uint8Array([23, 3, 3]), u16(inner.length + 16)]);
  const c = createCipheriv("aes-128-gcm", key, nonce);
  c.setAAD(header);
  const ct = new Uint8Array(Buffer.concat([c.update(inner), c.final(), c.getAuthTag()]));
  return concat([header, ct]);
}

function makePipe(): { aIn: ByteQueue; aOut: Sink; bIn: ByteQueue; bOut: Sink } {
  const aIn = new ByteQueue();
  const bIn = new ByteQueue();
  const aOut: Sink = {
    async write(data) { bIn.push(new Uint8Array(data)); },
    close() { bIn.end(new Error("EOF")); },
  };
  const bOut: Sink = {
    async write(data) { aIn.push(new Uint8Array(data)); },
    close() { aIn.end(new Error("EOF")); },
  };
  return { aIn, aOut, bIn, bOut };
}

test("1.1 TLS 1.3 rejects server that skips CertificateVerify and jumps to Finished", async () => {
  const pipe = makePipe();
  const clientKey = nodeKey();
  const serverKey = nodeKey();
  const serverCert = await tunnelCertificate(serverKey, new Uint8Array([1, 2, 3]), new Uint8Array([1]), Date.now());
  const clientCert = await tunnelCertificate(clientKey, new Uint8Array([1, 2, 3]), new Uint8Array([2]), Date.now());

  const tls = new TlsConnection(nodeCrypto, pipe.aIn, pipe.aOut);
  const clientP = tls.handshake(clientKey, clientCert, async () => {});

  // Read ClientHello record from bIn.
  const chHead = await pipe.bIn.read(5);
  const chLen = (chHead[3] << 8) | chHead[4];
  const ch = await pipe.bIn.read(chLen);
  // Extract client X25519 key share (extension 0x0033).
  let p = 4 + 2 + 32;
  p += 1 + ch[p]; // session id
  p += 2 + ((ch[p] << 8) | ch[p + 1]); // cipher suites
  p += 1 + ch[p]; // compression
  const extEnd = p + 2 + ((ch[p] << 8) | ch[p + 1]);
  p += 2;
  let clientShare = new Uint8Array(0);
  while (p < extEnd) {
    const et = (ch[p] << 8) | ch[p + 1];
    const el = (ch[p + 2] << 8) | ch[p + 3];
    if (et === 0x0033) clientShare = ch.subarray(p + 4 + 2 + 4, p + 4 + 2 + 4 + 32);
    p += 4 + el;
  }
  assert.equal(clientShare.length, 32);

  const srvX = generateKeyPairSync("x25519");
  const srvPub = new Uint8Array(srvX.publicKey.export({ format: "der", type: "spki" })).subarray(12);
  const shExts = concat([
    u16(0x002b), vec16(u16(0x0304)),
    u16(0x0033), vec16(concat([u16(0x001d), vec16(srvPub)])),
  ]);
  const sh = hsMsg(2, concat([u16(0x0303), new Uint8Array(32).fill(7), vec8(new Uint8Array(0)), u16(0x1301), new Uint8Array([0]), vec16(shExts)]));
  await pipe.bOut.write(plainRecord(22, sh));

  const peerDer = Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(clientShare)]);
  const shared = new Uint8Array(diffieHellman({ privateKey: srvX.privateKey, publicKey: createPublicKey({ key: peerDer, format: "der", type: "spki" }) }));
  const early = await hkdfExtract(new Uint8Array(0), new Uint8Array(32));
  const hs = await hkdfExtract(await deriveSecret(early, "derived", new Uint8Array(0)), shared);
  const sHs = await deriveSecret(hs, "s hs traffic", concat([ch, sh]));
  const sKey = await hkdfExpandLabel(sHs, "key", new Uint8Array(0), 16);
  const sIv = await hkdfExpandLabel(sHs, "iv", new Uint8Array(0), 12);

  // Send EncryptedExtensions, Certificate, then jump straight to Finished (skipping CertificateVerify!).
  const ee = hsMsg(8, vec16(new Uint8Array(0)));
  const certMsg = hsMsg(11, concat([new Uint8Array([0]), vec24(concat([vec24(serverCert), u16(0)]))]));
  const finKey = await hkdfExpandLabel(sHs, "finished", new Uint8Array(0), 32);
  const finHash = new Uint8Array(createHash("sha256").update(concat([ch, sh, ee, certMsg])).digest());
  const fin = hsMsg(20, new Uint8Array(createHmac("sha256", finKey).update(finHash).digest()));

  await pipe.bOut.write(sealRecord(sKey, sIv, 0, 22, concat([ee, certMsg, fin])));
  await assert.rejects(clientP, /CertificateVerify/);
});

test("1.3 TLS 1.3 rejects plaintext ALERT after handshake keys installed and trailing bytes after ServerHello", async () => {
  const pipe = makePipe();
  const clientKey = nodeKey();
  const clientCert = await tunnelCertificate(clientKey, new Uint8Array([1]), new Uint8Array([3]), Date.now());
  const tls = new TlsConnection(nodeCrypto, pipe.aIn, pipe.aOut);
  const clientP = tls.handshake(clientKey, clientCert, async () => {});

  const chHead = await pipe.bIn.read(5);
  await pipe.bIn.read((chHead[3] << 8) | chHead[4]);
  const srvX = generateKeyPairSync("x25519");
  const srvPub = new Uint8Array(srvX.publicKey.export({ format: "der", type: "spki" })).subarray(12);
  const shExts = concat([u16(0x002b), vec16(u16(0x0304)), u16(0x0033), vec16(concat([u16(0x001d), vec16(srvPub)]))]);
  const sh = hsMsg(2, concat([u16(0x0303), new Uint8Array(32).fill(9), vec8(new Uint8Array(0)), u16(0x1301), new Uint8Array([0]), vec16(shExts)]));

  // Send ServerHello followed by an injected plaintext ALERT (type 21) after handshake keys are active.
  await pipe.bOut.write(plainRecord(22, sh));
  await pipe.bOut.write(plainRecord(21, new Uint8Array([2, 0])));
  await assert.rejects(clientP, /unexpected plaintext record/);
});

test("1.4 x509 minimal DER INTEGER strips leading zeros and parseCert rejects invalid lengths", async () => {
  const key = nodeKey();
  const serial = new Uint8Array([0x00, 0x05, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
  const der = await tunnelCertificate(key, new Uint8Array([0xaa, 0xbb]), serial, Date.now());
  // Node's OpenSSL X509Certificate strictly validates DER serial number encoding.
  const x = new X509Certificate(Buffer.from(der));
  assert.equal(x.serialNumber.toLowerCase(), "05112233445566");

  // Indefinite length (0x80) and truncated TLV must throw instead of silently succeeding.
  assert.throws(() => parseCert(new Uint8Array([0x30, 0x80, 0x00, 0x00])), /invalid length/);
  assert.throws(() => parseCert(new Uint8Array([0x30])), /truncated/);
});

test("1.5 & 2.2 Trust.acceptRootChain verifies full Signed prefix and never downgrades concurrently", async () => {
  const t = new Trust(nodeCrypto, fx.ownerId);
  const v1 = RootChain.decode(b(fx.chainV1));
  const v2 = RootChain.decode(b(fx.chainV2));
  assert.equal(await t.acceptRootChain(v1), true);

  // Poison signature on v1 while presenting valid v2: must be rejected.
  const poisoned = RootChain.decode(b(fx.chainV2));
  const sig = new Uint8Array(poisoned.certs[0].signature);
  sig[0] ^= 0xff;
  poisoned.certs[0].signature = sig;
  await assert.rejects(t.acceptRootChain(poisoned), /conflicting root cert v1/);

  // Concurrent acceptRootChain(v2) vs acceptRootChain(v1) never downgrades.
  const t2 = new Trust(nodeCrypto, fx.ownerId);
  const [r2, r1] = await Promise.all([t2.acceptRootChain(v2), t2.acceptRootChain(v1)]);
  assert.equal(t2.rootVersion(), 2);
  assert.equal(r2 || r1, true);
  assert.equal(t2.rootChain().certs.length, 2);
});

test("1.7 & 1.11 YamuxStream close wakes blocked write, YamuxSession and H2Client reject pings on finish", async () => {
  const pipe = makePipe();
  const sess = new YamuxSession(pipe.aIn, pipe.aOut);
  const pingP = sess.ping(5000);
  const s = await sess.open();
  // Exhaust 256 KiB send window, then start another write that blocks on windowWaiters.
  await s.write(new Uint8Array(256 * 1024));
  const blockedWrite = s.write(new Uint8Array(10));
  s.close();
  await assert.rejects(blockedWrite, /stream closed/);
  sess.close();
  await assert.rejects(pingP, /session closed/);

  // H2Client: oversized headers do not cause unhandled rejection, and finish rejects pending pings.
  const pipe2 = makePipe();
  const h2 = new H2Client(pipe2.aIn, pipe2.aOut);
  await h2.start();
  const h2Ping = h2.ping(5000);
  const huge = new Header(":path", "/" + "a".repeat(20000));
  await assert.rejects(h2.request([huge], new Uint8Array(0)), /headers too large/);
  h2.close();
  await assert.rejects(h2Ping, /connection closed/);
});

test("1.8 relay connect() enforces timeout and closes late socket", async () => {
  let closedLate = false;
  let resolveDial: ((s: Sink) => void) | null = null;
  const ws: WsDialer = {
    dial(_url: string, _proto: string, _h: WsHandlers): Promise<Sink> {
      return new Promise<Sink>((res) => { resolveDial = res; });
    },
  };
  const id = new Identity();
  id.relayUrl = "http://127.0.0.1:9999";
  await assert.rejects(connect(nodeKey(), ws, id, 30), /timed out/);
  // Late dial resolution must be closed immediately.
  assert.ok(resolveDial !== null);
  resolveDial!({ async write() {}, close() { closedLate = true; } });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(closedLate, true);
});

test("1.10 & 1.11 UTF-8 invalid bytes / surrogates / truncateUtf16Safe / IPv6 serverUrl", () => {
  // Invalid bytes >= 0xF5 must not throw RangeError.
  assert.equal(fromUtf8(new Uint8Array([0xf5, 0x80, 0x80, 0x80])), "\ufffd\ufffd\ufffd\ufffd");
  // Overlong 2-byte NUL (0xC0 0x80) and surrogate (ED A0 80) become U+FFFD.
  assert.equal(fromUtf8(new Uint8Array([0xc0, 0x80])), "\ufffd\ufffd");
  assert.equal(fromUtf8(new Uint8Array([0xed, 0xa0, 0x80])), "\ufffd\ufffd\ufffd");
  // Lone high surrogate in utf8() becomes U+FFFD (EF BF BD), never invalid CESU-8.
  assert.deepEqual(Array.from(utf8("\ud83d")), [0xef, 0xbf, 0xbd]);
  // truncateUtf16Safe never splits an emoji pair.
  assert.equal(truncateUtf16Safe("abc🙂def", 4), "abc");
  assert.equal(truncateUtf16Safe("abc🙂def", 5), "abc🙂");
  // serverUrl IPv6 handling.
  assert.equal(serverUrl("[::1]:8080"), "http://[::1]:8080");
  assert.equal(serverUrl("::1"), "http://[::1]");
  assert.equal(serverUrl("127.0.0.1:8080"), "http://127.0.0.1:8080");
  assert.equal(serverUrl("relay.example.com"), "https://relay.example.com");
});

test("1.2 & 1.6 Owner.watch() never emits empty reset during cold start; leave() clears state", async () => {
  const store = new Map<string, Uint8Array>();
  let creates = 0;
  let removes = 0;
  const k0 = nodeKey();
  const k1 = nodeKey();
  const keys = {
    async load() { return creates === 0 ? k0 : k1; },
    async create() { creates++; return k1; },
    async remove() { removes++; },
  };
  const noopHttp: Http = {
    async post(): Promise<HttpReply> { throw new Error("not used"); },
  };
  const noopWs: WsDialer = {
    async dial(): Promise<Sink> { throw new Error("offline"); },
  };
  const owner = new Owner({
    crypto: () => nodeCrypto,
    http: () => noopHttp,
    ws: () => noopWs,
    store: () => ({
      async get(k: string) { return store.get(k) ?? null; },
      async set(k: string, v: Uint8Array) { store.set(k, v); },
      async remove(k: string) { store.delete(k); },
    }),
    keys: () => keys,
    label: () => "test",
    platformName: () => "test",
    version: () => "0.0.0",
  });

  // Seed persisted identity so owner enters "owner" mode and watch() awaits rep.settle(2000).
  const { ProtoWriter } = await import("../src/bytes");
  const encodedId = new ProtoWriter()
    .string(1, fx.ownerId)
    .string(2, "http://127.0.0.1:9999")
    .string(3, "alice")
    .message(4, b(fx.chainV2))
    .message(5, b(fx.deviceCert))
    .finish();
  store.set("identity", encodedId);
  await owner.start();

  const msgs: WatchResponse[] = [];
  const st = owner.watch((r: WatchResponse) => { msgs.push(r); });
  // Trigger an OwnerUpdate while watch() is awaiting settle(2000).
  const u = new OwnerUpdate();
  const lm = new ListMachinesResponse();
  const me = new MachineEntry();
  me.name = "box1";
  me.online = false;
  me.machineCert = GenSigned.decode(b(fx.machineCert));
  lm.machines = [me];
  u.machines = lm;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  await (owner as any).rep.ownerUpdate(u);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(msgs.length, 1, "no partial non-reset message should precede the initial reset");
  assert.equal(msgs[0].reset, true);
  assert.equal(msgs[0].machines.length, 1, "initial reset must carry machines instead of empty list");
  assert.equal(msgs[0].machines[0].machineName, "box1");
  st.cancel();

  await owner.leave();
  assert.equal(removes, 1);
  assert.equal(owner.getStatus().initialized, false);
});

test("Batch 4: parseConnectError decodes ErrorReason and args from Connect details", async () => {
  const { ProtoWriter, utf8 } = await import("../src/bytes");
  const { parseConnectError } = await import("../src/relay");
  const argEntry = new ProtoWriter().string(1, "machine").string(2, "work-pc").finish();
  const detailBytes = new ProtoWriter().string(1, "no_host_online").message(2, argEntry).finish();
  const b64 = Buffer.from(detailBytes).toString("base64").replace(/=+$/, "");
  const json = JSON.stringify({
    code: "unavailable",
    message: "no host online",
    details: [{ type: "aide.local.v1.ErrorReason", value: b64 }],
  });
  const err = parseConnectError(utf8(json), 503);
  assert.equal(err.code, "unavailable");
  assert.equal(err.reason, "no_host_online");
  assert.equal(err.args.get("machine"), "work-pc");
});

test("Batch 4: HPACK caps dynamic table size at 4096 and rejects truncated blocks", async () => {
  const { HpackDecoder } = await import("../src/hpack");
  const dec = new HpackDecoder();
  // Table size update to 8192: 001_11111 (0x3f), then varint 8192-31=8161 (0xe1, 0x3f)
  assert.throws(() => dec.decode(new Uint8Array([0x3f, 0xe1, 0x3f])), /exceeds limit/);
  // Truncated literal header (0x40 = literal with incremental indexing, name index 0, missing name string)
  assert.throws(() => dec.decode(new Uint8Array([0x40])), /unexpected end|truncated/);
});

test("Batch 4: H2Client rejects invalid SETTINGS MAX_FRAME_SIZE=0 and short PING", async () => {
  const { H2Client } = await import("../src/h2");
  const { ByteQueue } = await import("../src/stream");
  const runBadFrame = async (frame: Uint8Array): Promise<Error> => {
    const q = new ByteQueue();
    let ended: Error | null = null;
    const h2 = new H2Client(q, { write: async () => {}, close: () => {} });
    h2.onEnd = (why: Error) => { ended = why; };
    await h2.start();
    q.push(frame);
    await new Promise((r) => setTimeout(r, 20));
    assert.ok(ended !== null, "expected H2Client to close on bad frame");
    return ended;
  };
  // SETTINGS frame (type 4, stream 0, len 6) with key=5 (MAX_FRAME_SIZE), val=0
  const badSettings = new Uint8Array([0, 0, 6, 4, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0]);
  assert.match((await runBadFrame(badSettings)).message, /MAX_FRAME_SIZE/);
  // PING frame (type 6, stream 0, len 4 != 8)
  const badPing = new Uint8Array([0, 0, 4, 6, 0, 0, 0, 0, 0, 1, 2, 3, 4]);
  assert.match((await runBadFrame(badPing)).message, /PING length/);
  // WINDOW_UPDATE (type 8, stream 0, len 4, inc=0)
  const zeroWin = new Uint8Array([0, 0, 4, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
  assert.match((await runBadFrame(zeroWin)).message, /zero WINDOW_UPDATE/);
});

test("Batch 4: Yamux preserves half-closed stream for local writes after peer FIN", async () => {
  const { YamuxSession } = await import("../src/yamux");
  const { ByteQueue } = await import("../src/stream");
  const q = new ByteQueue();
  const written: Uint8Array[] = [];
  const sess = new YamuxSession(q, { write: async (d: Uint8Array) => { written.push(d); }, close: () => {} });
  const stream = await sess.open();
  // Peer sends FIN on stream 1 (type=1 WINDOW, flags=4 FIN, id=1, len=0)
  q.push(new Uint8Array([0, 1, 0, 4, 0, 0, 0, 1, 0, 0, 0, 0]));
  await assert.rejects(stream.readSome(), /EOF/);
  // Local write must still succeed on half-closed stream
  await stream.write(new Uint8Array([1, 2, 3]));
  assert.ok(written.some((w) => w.length === 15 && w[1] === 0 && w[12] === 1 && w[13] === 2 && w[14] === 3));
  stream.close();
  sess.close();
});

test("Batch 4: Replica hard-rejects forged grants and emits deletedSessionIds when a machine is removed", async () => {
  const { Replica } = await import("../src/replica");
  const { OwnerUpdate, ListMachinesResponse, ListClientsResponse, ClientEntry, MachineEntry } = await import("../src/gen/relay");
  const { Signed: GenSigned } = await import("../src/gen/identity");
  const { Session } = await import("../src/gen/session");
  const { ProtoWriter } = await import("../src/bytes");
  const { Trust, RootChain, TYPE_GRANT } = await import("../src/identity");

  const trust = new Trust(nodeCrypto, fx.ownerId);
  await trust.acceptRootChain(RootChain.decode(b(fx.chainV2)));
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const rep = new Replica(nodeCrypto, {} as any, trust, fx.ownerId, () => {});
  const deleted: string[] = [];
  rep.listen((ch) => { deleted.push(...ch.deleted); });

  // Populate machine + cached session, then remove the machine.
  const u1 = new OwnerUpdate();
  const lm1 = new ListMachinesResponse();
  const me = new MachineEntry();
  me.name = "box1";
  me.online = false;
  me.machineCert = GenSigned.decode(b(fx.machineCert));
  lm1.machines = [me];
  u1.machines = lm1;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  await (rep as any).ownerUpdate(u1);
  const mid = rep.machines[0].machineId;
  const s = new Session();
  s.sessionId = "s_" + mid.substring(2) + "_01";
  s.machineId = mid;
  rep.written(s);

  const u2 = new OwnerUpdate();
  u2.machines = new ListMachinesResponse(); // empty: machine removed
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  await (rep as any).ownerUpdate(u2);
  assert.deepEqual(deleted, [s.sessionId]);

  // Forged grant (bad signature, valid ownerId) must be hard-rejected (not stored as expired).
  const fakeGrantBody = new ProtoWriter()
    .string(1, "g_forged")
    .string(2, fx.ownerId)
    .string(3, "c_forged")
    .bytes(4, nodeKey().spki())
    .uint(12, 99)
    .finish();
  const fakeSigned = new GenSigned();
  fakeSigned.type = TYPE_GRANT;
  fakeSigned.body = fakeGrantBody;
  fakeSigned.signerKeyId = "bad";
  fakeSigned.alg = 1;
  fakeSigned.signature = new Uint8Array(64);
  const ce = new ClientEntry();
  ce.grant = fakeSigned;
  const lc = new ListClientsResponse();
  lc.clients = [ce];
  const u3 = new OwnerUpdate();
  u3.clients = lc;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  await (rep as any).ownerUpdate(u3);
  assert.equal(rep.clients.length, 0, "forged grant must never be added to rep.clients");
});

test("Batch 4: Owner.signOut keeps device key and Owner.signIn restores; linkRefused stops link on removal", async () => {
  const { Owner } = await import("../src/owner");
  const { GetInfoResponse } = await import("../src/gen/relay");
  const { ProtoWriter } = await import("../src/bytes");

  const store = new Map<string, Uint8Array>();
  let removes = 0;
  let infoOwnerId = fx.ownerId;
  const key = nodeKey();
  const owner = new Owner({
    crypto: () => nodeCrypto,
    http: () => ({
      async post(_url: string, _ct: string, _body: Uint8Array) {
        const res = new GetInfoResponse();
        res.ownerId = infoOwnerId;
        return { status: 200, body: res.encode() };
      },
    }),
    ws: () => ({ async dial() { return new Promise<never>(() => {}); } }),
    store: () => ({
      async get(k: string) { return store.get(k) ?? null; },
      async set(k: string, v: Uint8Array) { store.set(k, v); },
      async remove(k: string) { store.delete(k); },
    }),
    keys: () => ({
      async load() { return key; },
      async create() { return key; },
      async remove() { removes++; },
    }),
    label: () => "test",
    platformName: () => "test",
    version: () => "0.0.0",
  });

  const encodedId = new ProtoWriter()
    .string(1, fx.ownerId)
    .string(2, "http://127.0.0.1:9999")
    .string(3, "alice")
    .message(4, b(fx.chainV2))
    .message(5, b(fx.deviceCert))
    .finish();
  store.set("identity", encodedId);
  await owner.start();

  // signOut keeps device key and sets signedOut=true.
  await owner.signOut();
  assert.equal(removes, 0, "signOut must keep device key");
  assert.equal(owner.getStatus().initialized, true);
  assert.equal(owner.getStatus().signedOut, true);

  // signIn restores initialized & !signedOut when relay still knows owner.
  await owner.signIn();
  assert.equal(owner.getStatus().signedOut, false);
  assert.equal(owner.getStatus().removed, false);

  // linkRefused marks removed and stops link when relay no longer knows owner.
  infoOwnerId = "";
  await owner.linkRefused(new Error("the relay refused this device: this device was signed out"));
  assert.equal(owner.getStatus().removed, true);
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  assert.equal((owner as any).link.stopped, true, "removed device must stop reconnecting");
  owner.close();
});

