// The generated message classes (src/gen, tools/protogen) against Go: every message the owner role uses, filled in
// by testdata/protofill (all fields, negative and 2^53-ish numbers, doubles, maps, oneofs, presence with zeros) and
// marshaled by Go, decodes and re-encodes to the same bytes.
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { ProtoReader, ProtoWriter } from "../src/bytes";
import { Session } from "../src/gen/session";
import { WatchResponse } from "../src/gen/machine";
import { REENCODE, registerAll } from "./registry";

const repo = resolve(import.meta.dirname, "../../..");

test("generated classes give Go's bytes back", () => {
  registerAll();
  const filled: Record<string, string> = JSON.parse(
    execFileSync("go", ["run", "./packages/owner-ts/testdata/protofill"], { cwd: repo, maxBuffer: 1 << 26 }).toString(),
  );
  let checked = 0;
  for (const [name, f] of REENCODE) {
    const want = filled[name];
    assert.ok(want !== undefined, "protofill has no " + name);
    const got = Buffer.from(f(new Uint8Array(Buffer.from(want, "base64")))).toString("base64");
    assert.equal(got, want, name);
    checked++;
  }
  assert.ok(checked > 100, "only " + checked + " messages");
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
