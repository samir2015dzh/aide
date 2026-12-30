// The identity layer against samples aide-identity checks too (testdata/identity.json): ids, the
// Signed envelope and its signing input, the root chain (taken, extended, a fork refused), and the certificates
// the chain's keys sign (a wrong signer or a machine id not its key's refused).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { base32, equal, fromUtf8, ProtoReader, ProtoWriter, utf8 } from "../src/bytes";
import { fingerprint, machineIdOf, ownerIdOf, RootChain, Signed, signingInput, Trust } from "../src/identity";
import { nodeCrypto, nodeKey } from "./nodecrypto";

const fx = JSON.parse(readFileSync(new URL("../testdata/identity.json", import.meta.url), "utf8"));
const b = (s: string) => new Uint8Array(Buffer.from(s, "base64"));

test("bytes: base32, UTF-8, protobuf varints", () => {
  assert.equal(base32(utf8("foobar")), "mzxw6ytboi"); // RFC 4648 test vector, lowercase, no padding
  for (const s of ["", "aide", "没送到 Hermes", "emoji 🙂"]) assert.equal(fromUtf8(utf8(s)), s);
  assert.deepEqual(utf8("没"), new Uint8Array(Buffer.from("没")));
  const w = new ProtoWriter().uint(1, 300).uint(2, 2 ** 40).string(3, "x").finish();
  const r = new ProtoReader(w);
  const got: number[] = [];
  while (r.next()) got.push(r.wire === 0 ? r.varint() : (r.skip(), -1));
  assert.deepEqual(got, [300, 2 ** 40, -1]);
});

test("ids as aide-identity makes them", async () => {
  for (const name of Object.keys(fx.keys)) {
    assert.equal(await fingerprint(nodeCrypto, b(fx.keys[name].spki)), fx.keys[name].keyId, name);
  }
  assert.equal(await ownerIdOf(nodeCrypto, b(fx.keys.root.spki)), fx.ownerId);
  assert.equal(await machineIdOf(nodeCrypto, b(fx.keys.machine.spki)), fx.machineId);
});

test("Signed: round trip and signing input", () => {
  const raw = b(fx.deviceCert);
  const s = Signed.decode(raw);
  assert.equal(s.type, "hermesh.identity.v1.OwnerDeviceCert");
  assert.equal(s.alg, 1);
  assert.ok(equal(s.encode(), raw), "re-encoded as it was written");
  assert.ok(equal(signingInput(s.type, s.body), b(fx.inputs.deviceCert)));
});

test("root chain and certificates", async () => {
  const t = new Trust(nodeCrypto, fx.ownerId);
  assert.equal(await t.acceptRootChain(RootChain.decode(b(fx.chainV1))), true);
  assert.equal(t.rootVersion(), 1);
  // The device cert is signed by v2's second key: not yet a current root key.
  await assert.rejects(t.verifyDeviceCert(Signed.decode(b(fx.deviceCert))), /current owner root key/);
  assert.equal(await t.acceptRootChain(RootChain.decode(b(fx.chainV2))), true);
  assert.equal(t.rootVersion(), 2);
  assert.equal(await t.acceptRootChain(RootChain.decode(b(fx.chainV1))), false, "a shorter chain is not taken");
  const d = await t.verifyDeviceCert(Signed.decode(b(fx.deviceCert)));
  assert.equal(d.label, "phone");
  assert.ok(equal(d.devicePublicKey, b(fx.keys.device.spki)));
  const m = await t.verifyMachineCert(Signed.decode(b(fx.machineCert)));
  assert.equal(m.machineId, fx.machineId);
  await assert.rejects(t.verifyMachineCert(Signed.decode(b(fx.badMachine))), /does not match key/);
  await assert.rejects(t.verifyDeviceCert(Signed.decode(b(fx.strangers))), /current owner root key/);
  assert.ok(equal(t.rootChain().encode(), b(fx.chainV2)), "the chain held, as it was written");
});

test("a forked chain is refused, a wrong owner's chain too", async () => {
  const t = new Trust(nodeCrypto, fx.ownerId);
  await t.acceptRootChain(RootChain.decode(b(fx.chainV2)));
  await assert.rejects(t.acceptRootChain(RootChain.decode(b(fx.forked))), /conflicting root cert v1/);
  const other = new Trust(nodeCrypto, "o_" + "a".repeat(24));
  await assert.rejects(other.acceptRootChain(RootChain.decode(b(fx.chainV1))), /different owner/);
});

test("a device key signs as the relay and the machines verify (DER over SHA-256)", async () => {
  const k = nodeKey(b(fx.keys.device.pkcs8));
  assert.ok(equal(k.spki(), b(fx.keys.device.spki)));
  const msg = utf8("hermesh-admit-v1\u0000relay\u0000nonce\u0000owner");
  assert.ok(await nodeCrypto.verifyP256(k.spki(), msg, await k.sign(msg)));
});
