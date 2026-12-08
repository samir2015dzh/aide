import { test } from "node:test";
import assert from "node:assert/strict";
import { codingAgentIds, codingAgentTitle } from "../../../../../packages/ui/src/agents.ts";
import { classifyOverviewLane } from "./overview/overviewLane.ts";
import { loadNotes, saveNotes, takePendingNotesForMessage, type DiffNote } from "./diffNotes.ts";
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

test("#254 classifies overview sessions into working, doneUnread, and idle lanes", () => {
  assert.equal(classifyOverviewLane({ status: 3, progress: undefined, seen: undefined } as never), "working");
  assert.equal(classifyOverviewLane({ status: 9, progress: undefined, seen: undefined } as never), "working");
  assert.equal(
    classifyOverviewLane({ status: 4, progress: { turnCount: 3 }, seen: { turns: 2 } } as never),
    "doneUnread",
  );
  assert.equal(
    classifyOverviewLane({ status: 4, progress: { turnCount: 3 }, seen: { turns: 3 } } as never),
    "idle",
  );
});

test("#255 formats pending turn-bound diff notes once and marks them delivered", () => {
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
  const formatted = takePendingNotesForMessage(
    "sess-1",
    (n) => `Notes (${n}):`,
    (n) => `- ${n.path}:${n.line} (T${n.turn})`,
  );
  assert.ok(formatted.includes("src/app.ts:42 (T2)"));
  assert.ok(formatted.includes("Use let instead"));
  assert.equal(loadNotes("sess-1")[0]?.delivery, "delivered");
  // Second send must not re-attach already delivered notes.
  const second = takePendingNotesForMessage("sess-1", (n) => `Notes (${n}):`, (n) => n.path);
  assert.equal(second, "");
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
