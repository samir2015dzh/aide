// The generated message classes (src/gen, tools/protogen) against protobuf-es: every message the owner role uses,
// filled in by filled.ts (all fields, negative and 2^53-ish numbers, doubles, maps, oneofs, presence with zeros),
// decodes and re-encodes to the same message, with nothing written twice or needlessly.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fromBinary, toBinary } from "@bufbuild/protobuf";
import { ProtoReader, ProtoWriter } from "../src/bytes";
import { Session } from "../src/gen/session";
import { WatchResponse } from "../src/gen/machine";
import { filled, messages } from "./filled";
import { REENCODE, registerAll } from "./registry";

test("generated classes give the same message back", () => {
  registerAll();
  const all = new Map([...messages()].map((m) => [m.typeName, m]));
  for (const [name, reencode] of REENCODE) {
    const desc = all.get(name);
    assert.ok(desc, "no message " + name);
    const want = toBinary(desc, filled(desc).message);
    const got = reencode(want);
    // Fields may come in another order (a oneof's after the others), so they are put in one again.
    assert.deepEqual(toBinary(desc, fromBinary(desc, got)), want, name);
    assert.equal(got.length, want.length, name);
  }
  assert.ok(REENCODE.size > 100, "only " + REENCODE.size + " messages");
});

test("signed varints and doubles", () => {
  for (const v of [0, 1, -1, -7, 2 ** 31 - 1, -(2 ** 31), 2 ** 52, -(2 ** 40) - 3, Number.MAX_SAFE_INTEGER, -Number.MAX_SAFE_INTEGER]) {
    const r = new ProtoReader(new ProtoWriter().int64(v).finish());
    assert.equal(r.int64(), v);
  }
  const r = new ProtoReader(new ProtoWriter().double(-2.25e10).double(0.1).finish());
  assert.equal(r.double(), -2.25e10);
  assert.equal(r.double(), 0.1);
});

test("unknown fields are skipped, nested messages decode", () => {
  const s = new Session();
  s.sessionId = "s_ab_1";
  const w = new WatchResponse();
  w.sessions.push(s);
  w.resumeToken = new Uint8Array([7]);
  const b = new ProtoWriter().tagged(999, 2).varint(1).varint(7).finish();
  const all = new Uint8Array(b.length + w.encode().length);
  all.set(b);
  all.set(w.encode(), b.length);
  const back = WatchResponse.decode(all);
  assert.equal(back.sessions[0].sessionId, "s_ab_1");
  assert.deepEqual(back.resumeToken, new Uint8Array([7]));
});
