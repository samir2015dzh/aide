import { test } from "node:test";
import assert from "node:assert/strict";
import { codingAgentIds, codingAgentTitle } from "../../../../../packages/ui/src/agents.ts";
import { followOutbox, loadNotes, markNotesSent, pendingNotesForMessage, saveNotes, type DiffNote } from "./diffNotes.ts";
import { missingAgents } from "./missingAgents.ts";

function mockStorage() {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => { store.set(k, v); },
      removeItem: (k: string) => { store.delete(k); },
    },
    configurable: true,
  });
  if (typeof globalThis.window === "undefined") {
    Object.defineProperty(globalThis, "window", {
      value: { dispatchEvent: () => true },
      configurable: true,
    });
  }
}

test("#255 formats pending turn-bound diff notes once and marks them delivered once the message went (#291 #9)", () => {
  mockStorage();
  const note: DiffNote = {
    id: "n1",
    path: "src/app.ts",
    side: "new",
    line: 42,
    text: "const x = 1;",
    body: "Use let instead",
    resolved: false,
    stale: false,
    at: Date.now(),
    turn: 2,
    delivery: "pending",
  };
  saveNotes("sess-1", [note]);
  const formatted = pendingNotesForMessage(
    "sess-1",
    (n) => `Notes (${n}):`,
    (n) => `- ${n.path}:${n.line} (T${n.turn})`,
  );
  assert.ok(formatted.text.includes("src/app.ts:42 (T2)"));
  assert.ok(formatted.text.includes("Use let instead"));
  assert.deepEqual(formatted.ids, ["n1"]);
  // Nothing is marked before the send went: a failed send takes them again.
  assert.equal(loadNotes("sess-1")[0]?.delivery, "pending");
  markNotesSent("sess-1", formatted.ids, "q1");
  assert.equal(loadNotes("sess-1")[0]?.delivery, "sending");
  // Riding on a message still queued, the next one does not carry them again.
  assert.equal(pendingNotesForMessage("sess-1", (n) => `Notes (${n}):`, (n) => n.path, (id) => id === "q1").text, "");
  saveNotes("sess-1", followOutbox(loadNotes("sess-1"), { q1: "delivered" }));
  assert.equal(loadNotes("sess-1")[0]?.delivery, "delivered");
  // Second send must not re-attach already delivered notes.
  const second = pendingNotesForMessage("sess-1", (n) => `Notes (${n}):`, (n) => n.path);
  assert.equal(second.text, "");
});

test("#259/#269 registers all expanded coding engines in catalog and missing-agent guides", () => {
  const expected = ["pi", "omp", "kimi", "cursor", "opencode", "gemini", "zcode", "kiro", "qoder", "qodercn", "mcode"];
  for (const id of expected) {
    assert.ok((codingAgentIds as readonly string[]).includes(id), `missing ${id} in codingAgentIds`);
    assert.ok(codingAgentTitle(id).length > 0, `empty title for ${id}`);
  }
  for (const id of ["pi", "omp", "zcode", "qodercn", "mcode"]) {
    assert.ok(missingAgents[id], `missing ${id} in missingAgents`);
    assert.ok(missingAgents[id].command.length > 0);
  }
});
