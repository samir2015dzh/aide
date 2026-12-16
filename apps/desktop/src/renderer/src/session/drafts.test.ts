import assert from "node:assert/strict";
import { test } from "node:test";
import { afterSend, DRAFT_KEEP_MAX, forgetDrafts, readDraft, readDraftFiles, writeDraft, writeDraftFiles } from "./drafts.ts";

function mockStorage() {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
      removeItem: (k: string) => void store.delete(k),
      key: (i: number) => [...store.keys()][i] ?? null,
      get length() {
        return store.size;
      },
    },
    configurable: true,
  });
  return store;
}

test("#291 #7 a conversation's draft is kept by its key and forgotten once empty", () => {
  const store = mockStorage();
  writeDraft("session:a", "half a thought");
  writeDraft("bot:b:new", "other");
  assert.equal(readDraft("session:a"), "half a thought");
  assert.equal(readDraft("session:c"), "");
  writeDraft("session:a", "");
  assert.equal(readDraft("session:a"), "");
  // Too large to keep on disk: not kept there (it lasts as long as the window).
  writeDraft("session:big", "x".repeat(DRAFT_KEEP_MAX + 1));
  assert.equal(readDraft("session:big"), "");
  store.set("unrelated", "stays");
  writeDraftFiles("session:a", [{ url: "blob:1" }]);
  assert.deepEqual(readDraftFiles("session:a"), [{ url: "blob:1" }]);
  const revoked: unknown[] = [];
  forgetDrafts((f) => revoked.push(f));
  assert.deepEqual(revoked, [{ url: "blob:1" }]);
  assert.equal(readDraft("bot:b:new"), "");
  assert.deepEqual(readDraftFiles("session:a"), []);
  assert.equal(store.get("unrelated"), "stays");
});

test("#291 #8 a send clears the box only when nothing was written meanwhile", () => {
  assert.equal(afterSend("hello", "hello"), "");
  assert.equal(afterSend("hello and more", "hello"), "hello and more");
  assert.equal(afterSend("", "hello"), "");
});
