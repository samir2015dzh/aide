// The tunnel's TLS 1.3 against the machine's real end: a Go program (testdata/tlspeer) running pkg/transport's
// ServerHandshake (Go's crypto/tls, the device's certificate checked by VerifyPeer), then HTTP/2. The device's
// certificate is taken and its device cert read on the machine; the machine's is checked here; a machine id not
// the one wanted, and a certificate whose key is not the device's, are refused.
import { test, after } from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { connect as tcp } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fromUtf8, utf8 } from "../src/bytes";
import { readAll } from "../src/connect";
import { Header } from "../src/hpack";
import { RootChain, Signed, Trust } from "../src/identity";
import { Identity } from "../src/relay";
import { ByteQueue } from "../src/stream";
import { openTunnelOver } from "../src/tunnel";
import { nodeCrypto, nodeKey } from "./nodecrypto";

const repo = resolve(import.meta.dirname, "../../..");
const bin = join(mkdtempSync(join(tmpdir(), "tlspeer-")), "tlspeer");
execFileSync("go", ["build", "-o", bin, "./packages/owner-ts/testdata/tlspeer"], { cwd: repo, stdio: "inherit" });
const peer = spawn(bin, [], { stdio: ["ignore", "pipe", "inherit"] });
after(() => peer.kill());
const info = JSON.parse(await new Promise<string>((done) => createInterface({ input: peer.stdout! }).once("line", done)));
const b = (s: string) => new Uint8Array(Buffer.from(s, "base64"));

function dial() {
  const q = new ByteQueue();
  const [host, port] = info.addr.split(":");
  const s = tcp(Number(port), host);
  s.on("data", (d: Buffer) => q.push(new Uint8Array(d)));
  s.on("close", () => q.end(new Error("EOF")));
  s.on("error", (e) => q.end(e));
  return { source: { read: (n: number) => q.read(n) }, sink: { async write(x: Uint8Array) { s.write(x); }, close() { s.end(); } } };
}

function identity(): Identity {
  const id = new Identity();
  id.ownerId = info.ownerId;
  id.rootChain = RootChain.decode(b(info.chain));
  id.deviceCert = Signed.decode(b(info.deviceCert));
  return id;
}

test("TLS 1.3 to the machine's real end, then HTTP/2", async () => {
  const key = nodeKey(b(info.devicePkcs8));
  const trust = new Trust(nodeCrypto, info.ownerId);
  await trust.acceptRootChain(identity().rootChain);
  const c = dial();
  const h2 = await openTunnelOver(nodeCrypto, key, identity(), trust, info.machineId, c.source, c.sink);
  for (const path of ["/one", "/two"]) {
    const r = await h2.request([new Header(":method", "POST"), new Header(":scheme", "https"), new Header(":authority", "m"), new Header(":path", path)], utf8("hello " + path));
    assert.equal(r.status, 200);
    assert.equal(r.header("x-device"), "harmony", "the machine read this device's cert from the tunnel certificate");
    assert.equal(fromUtf8(await readAll(r.data)), `${path}|hello ${path}`);
  }
  const big = new Uint8Array(100_000).fill(65);
  const r = await h2.request([new Header(":method", "POST"), new Header(":scheme", "https"), new Header(":authority", "m"), new Header(":path", "/big")], big);
  assert.equal((await readAll(r.data)).length, "/big|".length + big.length, "records split and joined both ways");
  h2.close();
});

test("another machine than the one wanted is refused", async () => {
  const trust = new Trust(nodeCrypto, info.ownerId);
  const c = dial();
  await assert.rejects(openTunnelOver(nodeCrypto, nodeKey(b(info.devicePkcs8)), identity(), trust, "m_" + "a".repeat(24), c.source, c.sink), /not m_a/);
});

test("a certificate whose key is not the device's is refused by the machine", async () => {
  const trust = new Trust(nodeCrypto, info.ownerId);
  const c = dial();
  // The device's credentials, another key: VerifyPeer on the machine refuses it.
  await assert.rejects(openTunnelOver(nodeCrypto, nodeKey(), identity(), trust, info.machineId, c.source, c.sink).then(async (h2) => {
    const r = await h2.request([new Header(":method", "POST"), new Header(":scheme", "https"), new Header(":authority", "m"), new Header(":path", "/x")], utf8("x"));
    await readAll(r.data);
  }));
});
