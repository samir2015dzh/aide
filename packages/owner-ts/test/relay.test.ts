// Against a real aide-relay (the Go server): a new server set up with its setup code and this device logged in to it
// (the cert checked as the Go side checks it), a wrong password refused in its words, the device admitted on the
// WebSocket, yamux pings answered, and the control stream carrying the library's own HTTP/2 and Connect to the
// owner's control service.
import { test, after } from "node:test";
import assert from "node:assert/strict";
import { ProtoReader } from "../src/bytes";
import { connect, ConnectError, logIn } from "../src/relay";
import { nodeCrypto, nodeKey } from "./nodecrypto";
import { nodeHttp, nodeWs } from "./nodeplatform";
import { startRelay } from "./relayfixture";
import { H2Client } from "../src/h2";
import { unary } from "../src/connect";

const relay = await startRelay();
after(() => relay.stop());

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
    // The control stream: the library's own HTTP/2 and Connect (as the HarmonyOS app runs them).
    const stream = await conn.control();
    const h2 = new H2Client(stream, stream);
    await h2.start();
    const body = await unary(h2, "relay", "aide.relay.v1.OwnerControlService", "GetLogin", new Uint8Array(0));
    await assert.rejects(unary(h2, "relay", "aide.relay.v1.OwnerControlService", "NoSuchMethod", new Uint8Array(0)),
      (e: unknown) => e instanceof ConnectError && e.code === "unimplemented");
    assert.ok((await h2.ping(5000)) >= 0, "the relay's HTTP/2 answers pings");
    h2.close();
    const r = new ProtoReader(body);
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
