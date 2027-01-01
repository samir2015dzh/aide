import assert from "node:assert/strict";
import { test } from "node:test";
import { withQuote } from "./quote.ts";

test("the selected text becomes a Markdown quote, with a line after it to write on", () => {
  assert.equal(withQuote("", " one \r\ntwo\n"), "> one\n> two\n\n");
  assert.equal(withQuote("", "a\n\n\n\nb"), "> a\n>\n> b\n\n"); // the gaps between blocks as one empty line
});

test("what is already written stays, the quote after it", () => {
  assert.equal(withQuote("About this:\n", "x"), "About this:\n\n> x\n\n");
  assert.equal(withQuote(withQuote("", "x"), "y"), "> x\n\n> y\n\n");
});
