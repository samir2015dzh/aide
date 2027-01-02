import { create, type MessageInitShape } from "@bufbuild/protobuf";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import {
  FailureKind,
  QuestionResolution,
  QuestionResolvedSchema,
  SessionEventSchema,
  type SessionEvent,
} from "@aide/proto/session";
import { describe, expect, test } from "vitest";
import { checkpoints, interrupter, isInterruption, resolutionTitle, transcript, turnStartedAt, userWords, autoAllowTrace } from "./transcript";
import { at } from "./testing";

let seq = 0n;
function ev(seconds: number, kind: MessageInitShape<typeof SessionEventSchema>["kind"]): SessionEvent {
  return create(SessionEventSchema, { seq: ++seq, ts: timestampFromDate(at(seconds)), kind });
}

const conversation = () => [
  ev(0, { case: "status", value: { status: 3 } }),
  ev(0, { case: "turnStarted", value: { turn: 1 } }),
  ev(1, { case: "userMessage", value: { text: "写 hello" } }),
  ev(2, { case: "toolCall", value: { callId: "c1", kind: "edit", summary: "hello.txt" } }),
  ev(3, { case: "toolResult", value: { callId: "c1", summary: "wrote hello.txt" } }),
  ev(4, { case: "questionAsked", value: { question: { questionId: "q1", items: [{ id: "i", text: "哪个？" }] } } }),
  ev(5, { case: "questionResolved", value: { questionId: "q1", resolution: QuestionResolution.ANSWERED, by: "owner", answers: [{ itemId: "i", selected: ["红"] }] } }),
  ev(6, { case: "toolCall", value: { callId: "c2", kind: "shell", summary: "sleep 1800" } }),
];

describe("transcript", () => {
  test("a rollback stays in the conversation, and the turns it discarded are no checkpoints", () => {
    const turn = (n: number, text: string) => [
      ev(n, { case: "turnStarted", value: { turn: n } }),
      ev(n, { case: "userMessage", value: { text } }),
      ev(n, { case: "userMessage", value: { text: text + ", and more" } }),
      ev(n, { case: "turnCompleted", value: { turn: n } }),
    ];
    const events = [...turn(1, "one"), ...turn(2, "two"), ...turn(3, "three"),
      ev(9, { case: "rolledBack", value: { turn: 1, lastTurn: 3, by: "owner" } }), ...turn(2, "two again")];
    const items = transcript(events, false);
    expect(items.find((i) => i.kind === "rollback")).toMatchObject({ turn: 1, lastTurn: 3, by: "owner" });
    const text = (s: bigint) => items.find((i) => i.seq === s && i.kind === "user");
    const kept = [...checkpoints(items)].map(([s, t]) => [text(s)?.kind === "user" && (text(s) as { text: string }).text, t]);
    expect(kept).toEqual([["one", 0], ["two again", 1]]);
  });

  test("messages between the session and the owner's agents, and who asked for each turn", () => {
    const items = transcript(
      [
        ev(0, { case: "turnStarted", value: { turn: 1, asker: "c_bot" } }),
        ev(1, { case: "messageReceived", value: { messageId: "msg_1", from: "c_helper", fromName: "helper", text: "check staging", delivered: "queued",
          attachments: [{ name: "build.log", mediaType: "text/plain", size: 23n }] } }),
        ev(2, { case: "messageSent", value: { messageId: "msg_2", to: "c_bot", toName: "bot", text: "halfway" } }),
      ],
      false,
    );
    expect(items[0].kind === "turn" && items[0].asker).toBe("c_bot");
    expect(items[1]).toMatchObject({ kind: "message", direction: "in", name: "helper", address: "c_helper", text: "check staging", delivered: "queued",
      attachments: [{ name: "build.log", mediaType: "text/plain", size: 23n }] }); // 工单 #240: its files are listed
    expect(items[2]).toMatchObject({ kind: "message", direction: "out", name: "bot", address: "c_bot", text: "halfway" });
  });
  test("a managed workspace's request, each change as it stands", () => {
    const items = transcript(
      [
        ev(0, { case: "workspaceRequest", value: { requestId: "wr_1", kind: "tool", item: "ripgrep", status: "pending", from: "agent" } }),
        ev(1, { case: "workspaceRequest", value: { requestId: "wr_1", kind: "tool", item: "ripgrep", status: "approved", from: "c_coord", fromName: "muse", note: "ok" } }),
      ],
      false,
    );
    expect(items.map((i) => i.kind === "workspaceRequest" && [i.request.requestId, i.request.status, i.request.fromName])).toEqual([
      ["wr_1", "pending", ""],
      ["wr_1", "approved", "muse"],
    ]);
  });
  test("who wrote each message: the starter, the owner, an agent, or not known", () => {
    const items = transcript(
      [
        ev(0, { case: "userMessage", value: { text: "do it", from: "c_bot", fromName: "Muse" } }),
        ev(1, { case: "userMessage", value: { text: "and also this", from: "owner", fromName: "" } }),
        ev(2, { case: "userMessage", value: { text: "older", from: "", fromName: "" } }),
      ],
      false,
    );
    expect(items.map((i) => i.kind === "user" && [i.text, i.from, i.fromName])).toEqual([
      ["do it", "c_bot", "Muse"],
      ["and also this", "owner", ""],
      ["older", "", ""],
    ]);
  });
  test("pairs calls with results and questions with answers, without status changes", () => {
    const items = transcript(conversation(), true);
    expect(items.map((i) => i.kind)).toEqual(["turn", "user", "tool", "question", "tool"]);
    const [, , done, q, last] = items;
    expect(done.kind === "tool" && done.result?.summary).toBe("wrote hello.txt");
    expect(done.kind === "tool" && done.running).toBe(false);
    expect(last.kind === "tool" && last.running).toBe(true);
    expect(q.kind === "question" && q.resolution?.by).toBe("owner");
  });

  test("nothing runs once the turn is over", () => {
    const items = transcript(conversation(), false);
    expect(items.some((i) => i.kind === "tool" && i.running)).toBe(false);
  });

  test("when the latest turn started", () => {
    const events = [ev(0, { case: "turnStarted", value: { turn: 2 } }), ev(65, { case: "turnCompleted", value: { turn: 2 } })];
    expect(turnStartedAt(events)).toEqual(at(0));
    expect(turnStartedAt([])).toBeUndefined();
  });

  test("a turn's end says how long it went, when its start is known", () => {
    const end = (turn: number) => ({ case: "turnCompleted" as const, value: { turn } });
    const items = transcript([ev(0, end(1)), ev(5, { case: "turnStarted", value: { turn: 2 } }), ev(89, end(2))], false);
    expect(items.flatMap((i) => (i.kind === "turnEnd" ? [i.took] : []))).toEqual([undefined, 84_000]);
  });

  test("how a question was settled", () => {
    const r = (o: object) => create(QuestionResolvedSchema, o);
    expect(resolutionTitle(r({ resolution: QuestionResolution.ANSWERED, by: "owner", answers: [{ selected: ["红"] }, { text: "深一点" }] }))).toBe(
      "你回答：红；深一点",
    );
    expect(resolutionTitle(r({ resolution: QuestionResolution.DECLINED, by: "c1" }), () => "bot")).toBe("bot 跳过了回答");
    expect(resolutionTitle(r({ resolution: QuestionResolution.TIMED_OUT, by: "aide" }))).toBe("无人回答，Agent 已自行继续");
  });

  test("an interruption is not a failure", () => {
    expect(isInterruption({ kind: FailureKind.INTERRUPTED } as never)).toBe(true);
    expect(isInterruption({ kind: FailureKind.RATE_LIMIT } as never)).toBe(false);
    expect(isInterruption(undefined)).toBe(false);
  });

  test("who interrupted", () => {
    expect(interrupter({ kind: FailureKind.INTERRUPTED, message: "interrupted by owner" } as never)).toBe("owner");
    expect(interrupter({ kind: FailureKind.INTERRUPTED, message: "interrupted by c_abc" } as never)).toBe("c_abc");
    expect(interrupter({ kind: FailureKind.INTERRUPTED, message: "agent revoked" } as never)).toBeUndefined();
    expect(interrupter({ kind: FailureKind.RATE_LIMIT, message: "interrupted by owner" } as never)).toBeUndefined();
  });
});

describe("a message's files (工单 #143)", () => {
  const list = "[Aide] Attached files, saved on this machine outside the worktree:\n- /m/a/shot.png (image/png, 12.0 KiB, shown as an image)";
  test("its words are the writer's, the list the agent reads left out; its files go with it", () => {
    const items = transcript([ev(1, { case: "userMessage", value: { text: `看这张\n\n${list}`, attachments: [{ name: "shot.png", mediaType: "image/png", size: 12n << 10n, sha256: "ab", image: true }] } })], false);
    const u = items.find((i) => i.kind === "user");
    expect(u?.kind === "user" && u.text).toBe("看这张");
    expect(u?.kind === "user" && u.attachments?.map((a) => a.name)).toEqual(["shot.png"]);
  });
  test("files alone have no words; words without files are as written", () => {
    expect(userWords(list, 1)).toBe("");
    expect(userWords(`a\n\n${list}`, 0)).toBe(`a\n\n${list}`);
  });
});

describe("ACP auto-allow trace, rescued sessions, and cache warmups (#210, #211, #214)", () => {
  test("preserves allow decision/reason and maps sessionRescued and cacheWarmup events", () => {
    const items = transcript(
      [
        ev(1, {
          case: "sessionRescued",
          value: {
            fromSessionId: "s_broken",
            fromTitle: "Broken Task",
            recoveredTurns: 4,
            modifiedFiles: ["src/a.ts"],
            recoveredItems: ["4 turns"],
            missingItems: ["in-flight stream"],
          },
        }),
        ev(2, {
          case: "toolCall",
          value: {
            callId: "c_read",
            kind: "read",
            summary: "src/a.ts",
            decision: "allow",
            reason: "session-allow:read",
          },
        }),
        ev(3, {
          case: "cacheWarmup",
          value: {
            auto: true,
            hit: true,
            usage: { inputTokens: 10n, cacheReadTokens: 48_000n, outputTokens: 2n },
          },
        }),
      ],
      false,
    );
    expect(items.map((i) => i.kind)).toEqual(["rescued", "tool", "cacheWarmup"]);
    expect(items[0].kind === "rescued" && items[0].rescued.fromSessionId).toBe("s_broken");
    expect(items[1].kind === "tool" && items[1].decision).toBe("allow");
    expect(items[1].kind === "tool" && items[1].reason).toBe("session-allow:read");
    expect(items[1].kind === "tool" && autoAllowTrace(items[1].call)).toEqual({ scope: "session", category: "read" });
    expect(autoAllowTrace({ decision: "allow", reason: "auto-allow:search" })).toEqual({ scope: "once", category: "search" });
    expect(autoAllowTrace({ decision: "deny", reason: "auto-allow:read" })).toBeUndefined();
    expect(items[2].kind === "cacheWarmup" && items[2].warmup.hit).toBe(true);
  });

  test("preserves forwarded source attribution on userMessage (#263)", () => {
    const items = transcript(
      [
        ev(1, {
          case: "userMessage",
          value: {
            text: "Please inspect this log",
            attachments: [],
            from: "owner",
            fromName: "",
            forwarded: {
              sourceSessionId: "s_src",
              sourceSessionTitle: "Backend API",
              sourceMachineId: "m_1",
              sourceMachineName: "vps-1",
              expectReply: true,
            },
          },
        }),
      ],
      false,
    );
    expect(items).toHaveLength(1);
    expect(items[0].kind).toBe("user");
    if (items[0].kind === "user") {
      expect(items[0].forwarded?.sourceMachineName).toBe("vps-1");
      expect(items[0].forwarded?.sourceSessionTitle).toBe("Backend API");
      expect(items[0].forwarded?.expectReply).toBe(true);
    }
  });
});

describe("an agent's stop for the owner (工单 #284)", () => {
  test("is in the transcript: who, what and when", () => {
    const items = transcript([
      ev(1, { case: "agentControl", value: { action: "interrupt", by: "c_muse", byName: "Muse" } }),
      ev(2, { case: "agentControl", value: { action: "archive", by: "c_muse", byName: "Muse" } }),
      ev(3, { case: "agentControl", value: { action: "something else", by: "c_muse", byName: "Muse" } }),
    ], false);
    expect(items.map((i) => (i.kind === "agentControl" ? `${i.byName} ${i.action} ${i.at?.getTime()}` : i.kind))).toEqual([
      `Muse interrupt ${at(1).getTime()}`,
      `Muse archive ${at(2).getTime()}`,
    ]);
  });
});

describe("a compaction of the agent's context (工单 #292)", () => {
  test("is said where it happened; other status changes are not", () => {
    const items = transcript([
      ev(0, { case: "status", value: { status: 3 } }),
      ev(1, { case: "userMessage", value: { text: "做完这个工单" } }),
      ev(2, { case: "agentMessage", value: { text: "先看一遍" } }),
      ev(3, { case: "status", value: { reason: "compacted" } }),
      ev(4, { case: "agentMessage", value: { text: "接着做完了" } }),
      ev(5, { case: "status", value: { status: 5, reason: "done" } }),
    ], false);
    expect(items.map((i) => (i.kind === "compacted" ? `compacted ${i.at?.getTime()}` : i.kind))).toEqual(["user", "agent", `compacted ${at(3).getTime()}`, "agent"]);
  });
});

describe("a turn cut short in a tool call (工单 #323)", () => {
  test("a call with no result is unknown once its turn failed, not those before it, nor while it runs", () => {
    const events = [...conversation(), ev(7, { case: "turnCompleted", value: { turn: 1, isError: true, failure: { kind: FailureKind.AGENT_CRASHED } } })];
    const unknown = (running: boolean, n: number) => transcript(events.slice(0, n), running).flatMap((it) => (it.kind === "tool" ? [!!it.unknown] : []));
    expect(unknown(true, events.length - 1)).toEqual([false, false]);
    expect(unknown(false, events.length)).toEqual([false, true]);
    // A later turn's end says nothing of this one's.
    const later = [...conversation(), ev(8, { case: "turnStarted", value: { turn: 2 } }), ev(9, { case: "turnCompleted", value: { turn: 2, isError: true } })];
    expect(transcript(later, false).some((it) => it.kind === "tool" && it.unknown)).toBe(false);
  });

  test("where DSH runs the session is said where it changed", () => {
    const items = transcript([ev(0, { case: "status", value: { reason: "dsh_by_itself" } }), ev(1, { case: "status", value: { reason: "dsh_desktop" } })], false);
    expect(items.map((it) => it.kind === "dshRuns" && it.inDesktop)).toEqual([false, true]);
  });
});
