// HPACK against RFC 7541's own examples (Appendix C: Huffman strings, the dynamic table across blocks) and the
// encoder against Node's HTTP/2 server; the HTTP/2 client against Node's server over an in-memory pipe.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer, type Http2ServerRequest, type Http2ServerResponse } from "node:http2";
import { Duplex } from "node:stream";
import { Header, HpackDecoder, hpackEncode } from "../src/hpack";
import { H2Client } from "../src/h2";
import { readAll } from "../src/connect";
import { ByteQueue } from "../src/stream";
import { utf8, fromUtf8 } from "../src/bytes";

const hex = (s: string) => new Uint8Array(Buffer.from(s.replace(/\s/g, ""), "hex"));
const pairs = (hs: Header[]) => hs.map((h) => `${h.name}: ${h.value}`);

test("HPACK: RFC 7541 C.4 (Huffman, dynamic table)", () => {
  const d = new HpackDecoder();
  assert.deepEqual(pairs(d.decode(hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff"))),
    [":method: GET", ":scheme: http", ":path: /", ":authority: www.example.com"]);
  assert.deepEqual(pairs(d.decode(hex("8286 84be 5886 a8eb 1064 9cbf"))),
    [":method: GET", ":scheme: http", ":path: /", ":authority: www.example.com", "cache-control: no-cache"]);
  assert.deepEqual(pairs(d.decode(hex("8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf"))),
    [":method: GET", ":scheme: https", ":path: /index.html", ":authority: www.example.com", "custom-key: custom-value"]);
});

test("HPACK: what it encodes, it decodes", () => {
  const hs = [new Header(":path", "/a/b"), new Header("Content-Type", "application/proto"), new Header("x-long", "v".repeat(300))];
  const got = new HpackDecoder().decode(hpackEncode(hs));
  assert.deepEqual(pairs(got), [":path: /a/b", "content-type: application/proto", "x-long: " + "v".repeat(300)]);
});

/** A pair of connected duplexes: one for Node's server, the other's bytes as the client's Source and Sink. */
function pipe() {
  const q = new ByteQueue();
  let server!: Duplex;
  server = new Duplex({
    read() {},
    write(chunk, _e, cb) { q.push(new Uint8Array(chunk)); cb(); },
    final(cb) { q.end(new Error("EOF")); cb(); },
  });
  return {
    server,
    source: { read: (n: number) => q.read(n) },
    sink: { async write(b: Uint8Array) { server.push(Buffer.from(b)); }, close() { server.push(null); } },
  };
}

test("HTTP/2 client against Node's server: requests at once, a large body both ways, trailers", async () => {
  const srv = createServer();
  srv.on("stream", (stream, headers) => {
    const parts: Buffer[] = [];
    stream.on("data", (c: Buffer) => parts.push(c));
    stream.on("end", () => {
      const got = Buffer.concat(parts);
      stream.respond({ ":status": 200, "x-path": String(headers[":path"]) }, { waitForTrailers: true });
      stream.on("wantTrailers", () => stream.sendTrailers({ "x-bytes": String(got.length) }));
      stream.end(Buffer.concat([got, Buffer.from("|"), Buffer.alloc(200_000, 7)]));
    });
  });
  const p = pipe();
  srv.emit("connection", p.server);
  const c = new H2Client(p.source, p.sink);
  await c.start();
  const big = new Uint8Array(300_000).fill(1);
  const [a, b] = await Promise.all([
    c.request([new Header(":method", "POST"), new Header(":scheme", "http"), new Header(":authority", "x"), new Header(":path", "/one")], big),
    c.request([new Header(":method", "POST"), new Header(":scheme", "http"), new Header(":authority", "x"), new Header(":path", "/two")], utf8("hi")),
  ]);
  assert.equal(a.status, 200);
  assert.equal(a.header("x-path"), "/one");
  assert.equal(b.header("x-path"), "/two");
  const bodyA = await readAll(a.data);
  const bodyB = await readAll(b.data);
  assert.equal(bodyA.length, 300_000 + 1 + 200_000);
  assert.equal(fromUtf8(bodyB.subarray(0, 3)), "hi|");
  assert.equal(a.trailer("x-bytes"), "300000");
  assert.ok((await c.ping(2000)) >= 0);
  c.close();
  srv.close();
});
