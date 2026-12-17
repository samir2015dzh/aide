import assert from "node:assert/strict";
import { test } from "node:test";
import { previewDocument, previewPolicy } from "./previewDoc.ts";

test("#295 a previewed page has its own policy first, after its doctype", () => {
  const meta = `<meta http-equiv="Content-Security-Policy" content="${previewPolicy}">`;
  assert.equal(previewDocument("<!DOCTYPE html><html><head><title>t</title></head><body>x</body></html>"), `<!DOCTYPE html>${meta}<html><head><title>t</title></head><body>x</body></html>`);
  assert.equal(previewDocument("<h1>周报</h1>"), `${meta}<h1>周报</h1>`);
  assert.equal(previewDocument("\n  <!doctype html>\n<p>x</p>"), `\n  <!doctype html>${meta}\n<p>x</p>`);
  // Nothing from the network or the app: only what the page carries.
  assert.match(previewPolicy, /default-src 'none'/);
  assert.doesNotMatch(previewPolicy, /script-src|'self'|https?:/);
});
