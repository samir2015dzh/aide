import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { forward, openUpstream } from "./gateway.ts";

test("forward returns 499 without leaking upstream connection when signal aborts before or during body read", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "aide-gw-"));
  const sock = path.join(dir, "aided.sock");
  let hits = 0;
  const srv = http.createServer((_req, res) => {
    hits++;
    res.writeHead(200, { "content-type": "application/json" });
    res.end("{}");
  });
  await new Promise<void>((r) => srv.listen(sock, r));
  try {
    const ac = new AbortController();
    const req = {
      method: "POST",
      headers: new Headers({ "content-type": "application/json" }),
      signal: ac.signal,
      arrayBuffer: async () => {
        ac.abort();
        return new TextEncoder().encode("{}").buffer;
      },
    } as unknown as Request;
    const res = await forward(req, "/aide.local.v1.LocalService/GetStatus", sock, {});
    assert.equal(res.status, 499);
    assert.equal(hits, 0);
    assert.equal(openUpstream(), 0);
  } finally {
    await new Promise<void>((r) => srv.close(() => r()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("forward proxies POST over Unix socket and releases upstream counter on response close", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "aide-gw-"));
  const sock = path.join(dir, "aided.sock");
  const srv = http.createServer((req, res) => {
    assert.equal(req.headers["aide-viewer"], "window");
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ ok: true }));
  });
  await new Promise<void>((r) => srv.listen(sock, r));
  try {
    const req = new Request("app://aide/api/aide.local.v1.LocalService/GetStatus", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    const res = await forward(req, "/aide.local.v1.LocalService/GetStatus", sock, {});
    assert.equal(res.status, 200);
    assert.deepEqual(await res.json(), { ok: true });
    // Allow close event microtask/tick to settle.
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(openUpstream(), 0);
  } finally {
    await new Promise<void>((r) => srv.close(() => r()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
