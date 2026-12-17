import assert from "node:assert/strict";
import { test } from "node:test";
import { afterSend, DRAFT_KEEP_MAX, dropDraftFiles, forgetDraft, forgetDrafts, readDraft, readDraftBase, readDraftFiles, settleSent, writeDraft, writeDraftBase, writeDraftFiles } from "./drafts.ts";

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

test("#291 #8 / #297 #15 a send takes only what went: what was written meanwhile stays", () => {
  assert.equal(afterSend("hello", "hello"), "");
  // Written on after it: the words that went are not left to be sent again.
  assert.equal(afterSend("hello and more", "hello"), "and more");
  assert.equal(afterSend("hello\nnext line", "hello"), "next line");
  // Changed within what went: the writer's, kept whole.
  assert.equal(afterSend("hallo and more", "hello"), "hallo and more");
  assert.equal(afterSend("", "hello"), "");
  // Only files went: the words are left as they are.
  assert.equal(afterSend("  indented", ""), "  indented");
});

test("#297 #7 #14 a send that went after the box turned to another conversation settles its own conversation only", () => {
  mockStorage();
  writeDraft("room:a", "sent words, then more");
  writeDraft("room:b", "b's half thought");
  let shown = "b's half thought";
  const show = (f: (cur: string) => string) => void (shown = f(shown));
  // The box shows b by now: b's words stay as they are; a's kept draft loses what went.
  settleSent("room:a", "sent words,", "room:b", show);
  assert.equal(shown, "b's half thought");
  assert.equal(readDraft("room:b"), "b's half thought");
  assert.equal(readDraft("room:a"), "then more");
  // Still on its own conversation: the box takes it.
  shown = "sent";
  settleSent("room:b", "sent", "room:b", show);
  assert.equal(shown, "");
});

test("#297 #14 the files a send took go from its own conversation, not the one shown now", () => {
  mockStorage();
  writeDraftFiles("session:a", [{ id: "1", url: "blob:1" }, { id: "2", url: "blob:2" }]);
  writeDraftFiles("session:b", [{ id: "3" }]);
  const revoked: string[] = [];
  dropDraftFiles<{ id: string; url?: string }>("session:a", ["1"], (d) => revoked.push(d.url!));
  assert.deepEqual(readDraftFiles("session:a"), [{ id: "2", url: "blob:2" }]);
  assert.deepEqual(readDraftFiles("session:b"), [{ id: "3" }]);
  assert.deepEqual(revoked, ["blob:1"]);
  dropDraftFiles("session:a", ["2"]);
  assert.deepEqual(readDraftFiles("session:a"), []);
});

test("#297 #35 a deleted conversation's draft goes with it, others stay", () => {
  const store = mockStorage();
  writeDraft("session:gone", "never sent");
  writeDraft("session:kept", "still here");
  writeDraftFiles("session:gone", [{ id: "1" }]);
  forgetDraft("session:gone");
  assert.equal(readDraft("session:gone"), "");
  assert.deepEqual(readDraftFiles("session:gone"), []);
  assert.equal(readDraft("session:kept"), "still here");
  assert.equal(store.size, 1);
});

test("#296 the machine's copy a session's box last agreed with is kept beside its words, and goes with them", () => {
  const store = mockStorage();
  assert.equal(readDraftBase("session:a"), undefined);
  writeDraftBase("session:a", { text: "写到一半", at: 1700 });
  writeDraft("session:a", "写到一半");
  assert.deepEqual(readDraftBase("session:a"), { text: "写到一半", at: 1700 });
  // Not a draft of its own: the words are still read as they were.
  assert.equal(readDraft("session:a"), "写到一半");
  store.set("aide.composer.draft.v1:base:session:bad", "{not json");
  assert.equal(readDraftBase("session:bad"), undefined);
  forgetDraft("session:a");
  assert.equal(readDraftBase("session:a"), undefined);
  writeDraftBase("session:b", { text: "b", at: 1 });
  forgetDrafts();
  assert.equal(readDraftBase("session:b"), undefined);
});
