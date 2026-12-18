import assert from "node:assert/strict";
import { test } from "node:test";
import { Code, ConnectError } from "@connectrpc/connect";
import { sessionGone } from "./goneSession.ts";
import { forgetDraft, keptSessionDrafts, readDraft, readDraftBase, sweepGoneDrafts, writeDraft, writeDraftBase } from "./drafts.ts";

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

// 工单 #297 #35: only the machine's own "no such session" says a session is gone.
test("#297 #35 a session is gone only when its machine says it keeps no such session", () => {
  const keyed = new ConnectError("no such session here", Code.NotFound);
  assert.equal(sessionGone(keyed, "s_m_1", () => ["session_not_found"]), true);
  assert.equal(sessionGone(keyed, "s_m_1", () => ["session_no_machine"]), false);
  assert.equal(sessionGone(new ConnectError("session s_m_1 not found", Code.NotFound), "s_m_1"), true, "an older machine's, worded the same");
  assert.equal(sessionGone(new ConnectError("work-mac is unreachable: offline", Code.Unavailable), "s_m_1"), false);
  assert.equal(sessionGone(new ConnectError("no machine owns this session", Code.NotFound), "s_m_1"), false, "the account's machines, not the session's");
  assert.equal(sessionGone(new ConnectError("the operation timed out", Code.DeadlineExceeded), "s_m_1"), false);
  assert.equal(sessionGone(new Error("Failed to fetch"), "s_m_1"), false);
});

test("#297 #35 as the app starts, drafts of sessions their machine says are gone are forgotten; the rest stay", async () => {
  mockStorage();
  writeDraft("session:gone", "half a thought");
  writeDraftBase("session:gone", { text: "x", at: 1 });
  writeDraftBase("session:onlybase", { text: "y", at: 2 });
  writeDraft("session:offline", "kept while its machine is out of reach");
  writeDraft("session:here", "still there");
  writeDraft("room:r1", "a room's");
  assert.deepEqual(keptSessionDrafts().sort(), ["gone", "here", "offline", "onlybase"]);
  const asked: string[] = [];
  const forgot = await sweepGoneDrafts(async (id) => {
    asked.push(id);
    if (id === "offline") throw new ConnectError("build-box is unreachable", Code.Unavailable);
    return id === "gone" || id === "onlybase";
  });
  assert.deepEqual(forgot.sort(), ["gone", "onlybase"]);
  assert.equal(asked.length, 4, "each kept session asked once");
  assert.equal(readDraft("session:gone"), "");
  assert.equal(readDraftBase("session:gone"), undefined);
  assert.equal(readDraftBase("session:onlybase"), undefined);
  assert.equal(readDraft("session:offline"), "kept while its machine is out of reach");
  assert.equal(readDraft("session:here"), "still there");
  assert.equal(readDraft("room:r1"), "a room's", "not a session's");
  forgetDraft("session:here");
  forgetDraft("session:offline");
  assert.deepEqual(keptSessionDrafts(), []);
});
