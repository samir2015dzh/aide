import { expect, test } from "vitest";
import { FailureKind, SessionStatus, type SessionEvent } from "@aide/proto/session";
import { sideAnswering, sideRows } from "./sidechat";

const events = (...kinds: [string, object][]) => kinds.map(([c, value], i) => ({ seq: BigInt(i + 1), kind: { case: c, value } })) as unknown as SessionEvent[];
const status = (s: SessionStatus): [string, object] => ["status", { status: s, reason: "" }];
const asks = (text: string): [string, object] => ["userMessage", { text, attachments: [] }];
const says = (text: string): [string, object] => ["agentMessage", { text }];
const turn = (n: number): [string, object] => ["turnStarted", { turn: n, asker: "owner" }];
const ends = (failure?: object): [string, object] => ["turnCompleted", { isError: !!failure, failure }];

test("a side chat shows what was asked and answered, no work and no lines of its own", () => {
  const got = events(turn(1), asks("why sticky?"), says("Let me look."), ["toolCall", { callId: "c", kind: "read" }], ["toolResult", { callId: "c" }], says("It follows the page."), ends(), status(SessionStatus.IDLE));
  expect(sideAnswering(got)).toBe(false);
  expect(sideRows(got, false, "Codex").map((r) => [r.kind, "text" in r ? r.text : "", "reply" in r ? r.reply : undefined])).toEqual(
    [["user", "why sticky?", undefined], ["agent", "Let me look.", undefined], ["agent", "It follows the page.", "Let me look.\n\nIt follows the page."]],
  );
});

test("while it answers, nothing is there to quote yet", () => {
  const got = events(turn(1), asks("why?"), status(SessionStatus.RUNNING), says("Because"));
  expect(sideAnswering(got)).toBe(true);
  expect(sideAnswering([]), "one just begun").toBe(true);
  expect(sideRows(got, true, "Codex").some((r) => r.kind === "agent" && r.reply !== undefined)).toBe(false);
});

test("a question that failed says why once; one stopped says so", () => {
  const failure = { kind: FailureKind.QUOTA, message: "raw", provider: "" };
  const failed = events(turn(1), asks("a"), ["error", { message: "raw", failure }], ends(failure), status(SessionStatus.IDLE), turn(2), asks("b"), ends({ kind: FailureKind.INTERRUPTED }), status(SessionStatus.IDLE));
  const rows = sideRows(failed, false, "Codex");
  expect(rows.map((r) => r.kind)).toEqual(["user", "failed", "user", "stopped"]);
  const why = rows.flatMap((r) => (r.kind === "failed" ? [r.why] : []));
  expect(why).toHaveLength(1);
  expect(why[0]).toBeTruthy();
  expect(why[0]).not.toContain("raw");
});
