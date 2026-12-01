// Against a real aide-relay (the Go server): a new server set up with its setup code and this device logged in to it
// (the cert checked as the Go side checks it), a wrong password refused in its words, the device admitted on the
// WebSocket, yamux pings answered, and the control stream carrying HTTP/2 to the owner's control service. HTTP/2 is
// Node's here (the library's own is a later batch): this proves the layers below it against the real relay.
import { test, after } from "node:test";
import assert from "node:assert/strict";
import { connect as h2connect } from "node:http2";
import { Duplex } from "node:stream";
import { ProtoReader } from "../src/bytes";
import { connect, ConnectError, logIn } from "../src/relay";
import { nodeCrypto, nodeKey } from "./nodecrypto";
import { nodeHttp, nodeWs } from "./nodeplatform";
import { startRelay } from "./relayfixture";
import type { YamuxStream } from "../src/yamux";

const relay = await startRelay();
after(() => relay.stop());

/** A yamux stream as a Node Duplex, for Node's HTTP/2 client. */
function duplex(s: YamuxStream): Duplex {
  const d = new Duplex({
    read() {
      s.readSome().then((b) => d.push(Buffer.from(b)), () => d.push(null));
    },
    write(chunk, _enc, cb) {
      s.write(new Uint8Array(chunk)).then(() => cb(), cb);
    },
    final(cb) {
      s.close();
      cb();
    },
  });
  return d;
}

test("set up, log in, be admitted, and reach the control service", async () => {
  const key = nodeKey();
  const id = await logIn(nodeCrypto, nodeHttp, relay.url, key, "owner", "correct horse battery", "HarmonyOS test", "harmonyos", relay.setupCode);
  assert.match(id.ownerId, /^o_[a-z2-7]{24}$/);
  assert.equal(id.account, "owner");
  assert.ok(id.rootChain.certs.length >= 1);

  const wrong = logIn(nodeCrypto, nodeHttp, relay.url, nodeKey(), "owner", "not the password", "another", "harmonyos", "");
  await assert.rejects(wrong, (e: unknown) => e instanceof ConnectError && e.code === "permission_denied");

  const again = await logIn(nodeCrypto, nodeHttp, relay.url, nodeKey(), "owner", "correct horse battery", "second device", "harmonyos", "");
  assert.equal(again.ownerId, id.ownerId);

  const conn = await connect(key, nodeWs, id);
  try {
    assert.ok((await conn.session.ping(5000)) >= 0, "the relay answers pings");
    const stream = await conn.control();
    const h2 = h2connect("http://relay", { createConnection: () => duplex(stream) });
    const body = await new Promise<Buffer>((done, fail) => {
      const req = h2.request({ ":method": "POST", ":path": "/aide.relay.v1.OwnerControlService/GetLogin", "content-type": "application/proto", "connect-protocol-version": "1" });
      const parts: Buffer[] = [];
      req.on("response", (h) => { if (h[":status"] !== 200) fail(new Error("HTTP " + h[":status"])); });
      req.on("data", (c: Buffer) => parts.push(c));
      req.on("end", () => done(Buffer.concat(parts)));
      req.on("error", fail);
      req.end();
    });
    h2.close();
    const r = new ProtoReader(new Uint8Array(body));
    const fields = new Map<number, string>();
    while (r.next()) { if (r.wire === 2) fields.set(r.field, r.string()); else r.skip(); }
    assert.ok([...fields.values()].includes("owner"), "GetLogin names the account: " + JSON.stringify([...fields]));
  } finally {
    conn.close();
  }
});

test("a device the relay does not know is refused admission", async () => {
  const key = nodeKey();
  const id = await logIn(nodeCrypto, nodeHttp, relay.url, nodeKey(), "owner", "correct horse battery", "third", "harmonyos", "");
  // Its credentials, another key's proof: refused.
  await assert.rejects(connect(key, nodeWs, id), /refused this device/);
});
