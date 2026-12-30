// TLS 1.3 client (RFC 8446) for the machine tunnel (PORT-SPEC §2.4, M7): TLS_AES_128_GCM_SHA256, X25519, ECDSA
// P-256 with SHA-256 both ways, ALPN h2, and this device's certificate when the machine asks for one (it always
// does: RequireAnyClientCert). The peer's certificate is handed to verifyPeer, and its CertificateVerify is checked
// with that certificate's key: the one proof that the peer holds the machine's key, which the relay in between can't
// fake. No resumption, no early data, no HelloRetryRequest (the machines take X25519).

import { concat, equal, fromUtf8, utf8 } from "./bytes";
import type { DeviceKey, TlsCrypto } from "./crypto";
import type { Sink, Source } from "./stream";
import { ByteQueue } from "./stream";
import { parseCert, PeerCert } from "./x509";

const HANDSHAKE = 22;
const APPLICATION = 23;
const ALERT = 21;
const CHANGE_CIPHER = 20;
const TLS_AES_128_GCM_SHA256 = 0x1301;
const X25519 = 0x001d;
const ECDSA_P256_SHA256 = 0x0403;
const MAX_PLAINTEXT = 16384;

function u16(n: number): Uint8Array {
  return new Uint8Array([(n >>> 8) & 255, n & 255]);
}
function u24(n: number): Uint8Array {
  return new Uint8Array([(n >>> 16) & 255, (n >>> 8) & 255, n & 255]);
}
function vec8(b: Uint8Array): Uint8Array {
  return concat([new Uint8Array([b.length]), b]);
}
function vec16(b: Uint8Array): Uint8Array {
  return concat([u16(b.length), b]);
}
function vec24(b: Uint8Array): Uint8Array {
  return concat([u24(b.length), b]);
}
function ext(type: number, body: Uint8Array): Uint8Array {
  return concat([u16(type), vec16(body)]);
}
function message(type: number, body: Uint8Array): Uint8Array {
  return concat([new Uint8Array([type]), vec24(body)]);
}

/** HKDF (RFC 5869) and TLS 1.3's labels over it, with SHA-256. */
class Schedule {
  private c: TlsCrypto;
  constructor(c: TlsCrypto) {
    this.c = c;
  }
  extract(salt: Uint8Array, ikm: Uint8Array): Promise<Uint8Array> {
    return this.c.hmacSha256(salt.length > 0 ? salt : new Uint8Array(32), ikm);
  }
  async expand(prk: Uint8Array, info: Uint8Array, n: number): Promise<Uint8Array> {
    const out: Uint8Array[] = [];
    let t = new Uint8Array(0);
    let got = 0;
    for (let i = 1; got < n; i++) {
      t = await this.c.hmacSha256(prk, concat([t, info, new Uint8Array([i])]));
      out.push(t);
      got += t.length;
    }
    return concat(out).subarray(0, n);
  }
  expandLabel(secret: Uint8Array, label: string, context: Uint8Array, n: number): Promise<Uint8Array> {
    const info = concat([u16(n), vec8(utf8("tls13 " + label)), vec8(context)]);
    return this.expand(secret, info, n);
  }
  async derive(secret: Uint8Array, label: string, transcript: Uint8Array): Promise<Uint8Array> {
    return this.expandLabel(secret, label, await this.c.sha256(transcript), 32);
  }
}

/** One direction's traffic keys and its record sequence number. */
class Traffic {
  key: Uint8Array;
  iv: Uint8Array;
  seq: number = 0;
  constructor(key: Uint8Array, iv: Uint8Array) {
    this.key = key;
    this.iv = iv;
  }
  nonce(): Uint8Array {
    const n = this.iv.slice();
    let s = this.seq++;
    for (let i = 11; i >= 4 && s > 0; i--) {
      n[i] ^= s & 255;
      s = Math.floor(s / 256);
    }
    return n;
  }
}

async function trafficOf(k: Schedule, secret: Uint8Array): Promise<Traffic> {
  return new Traffic(await k.expandLabel(secret, "key", new Uint8Array(0), 16), await k.expandLabel(secret, "iv", new Uint8Array(0), 12));
}

/** What the handshake learned of the peer. */
export class Peer {
  cert: PeerCert = new PeerCert();
  alpn: string = "";
}

/** The peer's certificate, to accept (resolve) or refuse (reject) before the handshake goes on. */
export type VerifyPeer = (cert: PeerCert) => Promise<void>;

/** A TLS 1.3 connection: application data in (read, readSome) and out (write), as an HTTP/2 client wants. */
export class TlsConnection implements Source, Sink {
  private c: TlsCrypto;
  private input: Source;
  private output: Sink;
  private incoming: ByteQueue = new ByteQueue();
  private send: Traffic | null = null;
  private recv: Traffic | null = null;
  private writing: Promise<void> = Promise.resolve();
  private closed: boolean = false;
  private handshakeDone: boolean = false;
  readonly peer: Peer = new Peer();

  constructor(c: TlsCrypto, input: Source, output: Sink) {
    this.c = c;
    this.input = input;
    this.output = output;
  }

  read(n: number): Promise<Uint8Array> {
    return this.incoming.read(n);
  }

  readSome(): Promise<Uint8Array> {
    return this.incoming.readSome();
  }

  write(b: Uint8Array): Promise<void> {
    const next = this.writing.then(async () => {
      if (this.closed) throw new Error("tls: connection closed");
      for (let at = 0; at < b.length; at += MAX_PLAINTEXT) await this.writeRecord(APPLICATION, b.subarray(at, Math.min(b.length, at + MAX_PLAINTEXT)));
    });
    this.writing = next.catch(() => {});
    return next;
  }

  private sendRecord(type: number, body: Uint8Array): Promise<void> {
    const next = this.writing.then(async () => {
      if (this.closed) throw new Error("tls: connection closed");
      await this.writeRecord(type, body);
    });
    this.writing = next.catch(() => {});
    return next;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    const next = this.writing.then(async () => {
      try {
        if (this.handshakeDone) await this.writeRecord(ALERT, new Uint8Array([1, 0]));
      } catch (e) {
        // ignore alert write failure on close
      } finally {
        this.output.close();
      }
    });
    this.writing = next.catch(() => {});
  }

  private async writeRecord(type: number, body: Uint8Array): Promise<void> {
    const t = this.send;
    if (t === null) {
      await this.output.write(concat([new Uint8Array([type, 3, 3]), vec16(body)]));
      return;
    }
    const inner = concat([body, new Uint8Array([type])]);
    const header = concat([new Uint8Array([APPLICATION, 3, 3]), u16(inner.length + 16)]);
    const sealed = await this.c.aesGcmSeal(t.key, t.nonce(), header, inner);
    await this.output.write(concat([header, sealed]));
  }

  /** The next record's content type and plaintext (decrypted once keys are set). */
  private async readRecord(): Promise<Uint8Array[]> {
    for (;;) {
      const h = await this.input.read(5);
      const n = (h[3] << 8) | h[4];
      if (n > MAX_PLAINTEXT + 256) throw new Error("tls: record too large");
      const body = await this.input.read(n);
      if (h[0] === CHANGE_CIPHER) continue; // middlebox compatibility: ignored
      const t = this.recv;
      if (t === null) return [new Uint8Array([h[0]]), body];
      if (h[0] !== APPLICATION) throw new Error("tls: unexpected plaintext record " + h[0]);
      const plain = await this.c.aesGcmOpen(t.key, t.nonce(), h, body);
      let end = plain.length - 1;
      while (end >= 0 && plain[end] === 0) end--;
      if (end < 0) throw new Error("tls: record without a content type");
      return [new Uint8Array([plain[end]]), plain.subarray(0, end)];
    }
  }

  /** Runs the handshake; then reads application data in the background. */
  async handshake(key: DeviceKey, certificate: Uint8Array, verifyPeer: VerifyPeer): Promise<void> {
    const k = new Schedule(this.c);
    const share = await this.c.x25519();
    const exts = concat([
      ext(0x002b, vec8(u16(0x0304))), // supported_versions: TLS 1.3
      ext(0x000a, vec16(u16(X25519))), // supported_groups
      ext(0x000d, vec16(u16(ECDSA_P256_SHA256))), // signature_algorithms
      ext(0x0033, vec16(concat([u16(X25519), vec16(share.publicKey())]))), // key_share
      ext(0x0010, vec16(vec8(utf8("h2")))), // ALPN
    ]);
    const hello = message(1, concat([u16(0x0303), this.c.random(32), vec8(this.c.random(32)), vec16(u16(TLS_AES_128_GCM_SHA256)), vec8(new Uint8Array([0])), vec16(exts)]));
    const transcript: Uint8Array[] = [hello];
    await this.sendRecord(HANDSHAKE, hello);

    // Handshake messages, across records as they come.
    let buf = new Uint8Array(0);
    const nextMessage = async (): Promise<Uint8Array> => {
      for (;;) {
        if (buf.length >= 4) {
          const n = (buf[1] << 16) | (buf[2] << 8) | buf[3];
          if (buf.length >= 4 + n) {
            const m = buf.subarray(0, 4 + n);
            buf = buf.subarray(4 + n);
            return m;
          }
        }
        const r = await this.readRecord();
        if (r[0][0] === ALERT) throw new Error("tls: the peer refused the handshake (alert " + r[1][1] + ")");
        if (r[0][0] !== HANDSHAKE) throw new Error("tls: unexpected record " + r[0][0]);
        buf = concat([buf, r[1]]);
      }
    };

    const sh = await nextMessage();
    if (sh[0] !== 2) throw new Error("tls: expected ServerHello");
    if (buf.length !== 0) throw new Error("tls: unexpected trailing plaintext after ServerHello");
    let at = 4 + 2;
    if (at + 33 > sh.length) throw new Error("tls: truncated ServerHello");
    if (equal(sh.subarray(at, at + 32), HRR_RANDOM)) throw new Error("tls: HelloRetryRequest not supported");
    at += 32;
    at += 1 + sh[at]; // session id
    if (at + 5 > sh.length) throw new Error("tls: truncated ServerHello");
    const suite = (sh[at] << 8) | sh[at + 1];
    if (suite !== TLS_AES_128_GCM_SHA256) throw new Error("tls: cipher suite " + suite);
    at += 3;
    const extEnd = at + 2 + ((sh[at] << 8) | sh[at + 1]);
    if (extEnd > sh.length) throw new Error("tls: truncated ServerHello extensions");
    at += 2;
    let peerShare = new Uint8Array(0);
    let version = 0;
    while (at + 4 <= extEnd) {
      const type = (sh[at] << 8) | sh[at + 1];
      const n = (sh[at + 2] << 8) | sh[at + 3];
      if (at + 4 + n > extEnd) throw new Error("tls: truncated ServerHello extension");
      const body = sh.subarray(at + 4, at + 4 + n);
      if (type === 0x002b && body.length >= 2) version = (body[0] << 8) | body[1];
      if (type === 0x0033 && body.length >= 4 && ((body[0] << 8) | body[1]) === X25519) {
        const keyLen = (body[2] << 8) | body[3];
        if (4 + keyLen <= body.length) peerShare = body.subarray(4, 4 + keyLen);
      }
      at += 4 + n;
    }
    if (version !== 0x0304 || peerShare.length !== 32) throw new Error("tls: the peer did not speak TLS 1.3 with X25519");
    transcript.push(sh);

    const shared = await share.shared(peerShare);
    const early = await k.extract(new Uint8Array(0), new Uint8Array(32));
    const hs = await k.extract(await k.derive(early, "derived", new Uint8Array(0)), shared);
    const cHs = await k.derive(hs, "c hs traffic", concat(transcript));
    const sHs = await k.derive(hs, "s hs traffic", concat(transcript));
    this.recv = await trafficOf(k, sHs);

    let certRequest: Uint8Array | null = null;
    let peerKey = new Uint8Array(0);
    let gotEE = false;
    let gotCertReq = false;
    let gotCert = false;
    let certVerified = false;
    for (;;) {
      const m = await nextMessage();
      const body = m.subarray(4);
      if (m[0] === 8) {
        if (gotEE || gotCertReq || gotCert || certVerified) throw new Error("tls: unexpected EncryptedExtensions");
        gotEE = true;
        // EncryptedExtensions: ALPN, if any.
        let p = 2;
        while (p + 4 <= body.length) {
          const type = (body[p] << 8) | body[p + 1];
          const n = (body[p + 2] << 8) | body[p + 3];
          if (p + 4 + n > body.length) throw new Error("tls: truncated EncryptedExtensions");
          if (type === 0x0010 && n >= 3) this.peer.alpn = fromUtf8(body.subarray(p + 7, p + 4 + n));
          p += 4 + n;
        }
      } else if (m[0] === 13) {
        if (!gotEE || gotCertReq || gotCert) throw new Error("tls: unexpected CertificateRequest");
        if (body.length < 1 || 1 + body[0] > body.length) throw new Error("tls: truncated CertificateRequest");
        gotCertReq = true;
        certRequest = body.subarray(1, 1 + body[0]);
      } else if (m[0] === 11) {
        if (!gotEE || gotCert) throw new Error("tls: unexpected Certificate");
        gotCert = true;
        // Certificate: one, as identity.PeerCredentials wants.
        if (body.length < 4) throw new Error("tls: truncated Certificate");
        const ctx = body[0];
        if (4 + ctx > body.length) throw new Error("tls: truncated Certificate");
        const listLen = (body[1 + ctx] << 16) | (body[2 + ctx] << 8) | body[3 + ctx];
        let p = 4 + ctx;
        const end = p + listLen;
        if (end > body.length) throw new Error("tls: truncated Certificate list");
        const certs: Uint8Array[] = [];
        while (p < end) {
          if (p + 3 > end) throw new Error("tls: truncated Certificate entry");
          const n = (body[p] << 16) | (body[p + 1] << 8) | body[p + 2];
          if (p + 3 + n + 2 > end) throw new Error("tls: truncated Certificate entry");
          certs.push(body.subarray(p + 3, p + 3 + n));
          p += 3 + n;
          const extLen = (body[p] << 8) | body[p + 1];
          if (p + 2 + extLen > end) throw new Error("tls: truncated Certificate extensions");
          p += 2 + extLen;
        }
        if (certs.length !== 1) throw new Error("tls: expected exactly one peer certificate");
        this.peer.cert = parseCert(certs[0]);
        peerKey = this.peer.cert.spki;
        await verifyPeer(this.peer.cert);
      } else if (m[0] === 15) {
        if (!gotCert || certVerified) throw new Error("tls: unexpected CertificateVerify");
        if (body.length < 4) throw new Error("tls: truncated CertificateVerify");
        const alg = (body[0] << 8) | body[1];
        const sigLen = (body[2] << 8) | body[3];
        if (4 + sigLen > body.length) throw new Error("tls: truncated CertificateVerify");
        const sig = body.subarray(4, 4 + sigLen);
        if (alg !== ECDSA_P256_SHA256) throw new Error("tls: peer signed with " + alg);
        const signed = concat([SPACES, utf8("TLS 1.3, server CertificateVerify\u0000"), await this.c.sha256(concat(transcript))]);
        if (peerKey.length === 0 || !(await this.c.verifyP256(peerKey, signed, sig))) throw new Error("tls: the peer does not hold its certificate's key");
        certVerified = true;
      } else if (m[0] === 20) {
        if (!gotCert || !certVerified || peerKey.length === 0) throw new Error("tls: peer Finished without CertificateVerify");
        const want = await this.c.hmacSha256(await k.expandLabel(sHs, "finished", new Uint8Array(0), 32), await this.c.sha256(concat(transcript)));
        if (!equal(want, body)) throw new Error("tls: the peer's Finished does not match");
        transcript.push(m);
        break;
      } else {
        throw new Error("tls: unexpected handshake message " + m[0]);
      }
      transcript.push(m);
    }
    if (!certVerified || peerKey.length === 0) throw new Error("tls: the peer did not prove possession of its certificate key");
    if (buf.length !== 0) throw new Error("tls: unexpected trailing handshake bytes after Finished");

    const master = await k.extract(await k.derive(hs, "derived", new Uint8Array(0)), new Uint8Array(32));
    const cAp = await k.derive(master, "c ap traffic", concat(transcript));
    const sAp = await k.derive(master, "s ap traffic", concat(transcript));

    this.send = await trafficOf(k, cHs);
    if (certRequest !== null) {
      const cert = message(11, concat([vec8(certRequest), vec24(concat([vec24(certificate), u16(0)]))]));
      transcript.push(cert);
      await this.sendRecord(HANDSHAKE, cert);
      const toSign = concat([SPACES, utf8("TLS 1.3, client CertificateVerify\u0000"), await this.c.sha256(concat(transcript))]);
      const cv = message(15, concat([u16(ECDSA_P256_SHA256), vec16(await key.sign(toSign))]));
      transcript.push(cv);
      await this.sendRecord(HANDSHAKE, cv);
    }
    const fin = message(20, await this.c.hmacSha256(await k.expandLabel(cHs, "finished", new Uint8Array(0), 32), await this.c.sha256(concat(transcript))));
    await this.sendRecord(HANDSHAKE, fin);
    this.send = await trafficOf(k, cAp);
    this.recv = await trafficOf(k, sAp);
    this.handshakeDone = true;
    void this.readLoop();
  }

  private async readLoop(): Promise<void> {
    try {
      for (;;) {
        const r = await this.readRecord();
        const type = r[0][0];
        if (type === APPLICATION) this.incoming.push(r[1]);
        else if (type === ALERT) {
          this.incoming.end(new Error(r[1][1] === 0 ? "EOF" : "tls: alert " + r[1][1]));
          return;
        }
        // HANDSHAKE after the handshake: NewSessionTicket (not used), KeyUpdate (the machines do not ask for it).
      }
    } catch (e) {
      this.incoming.end(e instanceof Error ? e : new Error("tls: connection broken"));
    }
  }
}

/** 64 spaces: what both CertificateVerify signatures start with (RFC 8446 §4.4.3). */
const SPACES = new Uint8Array(64).fill(0x20);
/** ServerHello.random of a HelloRetryRequest. */
const HRR_RANDOM = new Uint8Array([0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
  0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c]);
