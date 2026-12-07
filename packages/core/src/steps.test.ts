import { create } from "@bufbuild/protobuf";
import { SessionEventSchema, ToolCallSchema } from "@aide/proto/session";
import { describe, expect, test } from "vitest";
import { extractSessionChecklist, groupSteps, parseChecklist, parseUpdateSteps, replyEnds, stepSummary, toolObject, toolVerb, turnCopyText, turnTexts, turnTimeLine } from "./steps";
import type { TranscriptItem } from "./transcript";
import { now } from "./testing";

const call = (kind: string, summary: string, extra: object = {}) => create(ToolCallSchema, { callId: summary, kind, summary, ...extra });
const tool = (seq: number, kind: string, summary: string): TranscriptItem => ({ kind: "tool", seq: BigInt(seq), call: call(kind, summary), result: undefined, running: false });

describe("steps", () => {
  test("consecutive tool calls are one step; anything between them ends it", () => {
    const steps = groupSteps([
      { kind: "user", seq: 1n, text: "做", at: undefined, from: "", fromName: "" },
      tool(2, "read", "a.ts"),
      tool(3, "read", "b.ts"),
      tool(4, "shell", "go test"),
      { kind: "agent", seq: 5n, text: "好", at: undefined },
      tool(6, "edit", "a.ts"),
    ]);
    expect(steps.map((s) => s.kind)).toEqual(["user", "tools", "agent", "tools"]);
    expect(steps[1].kind === "tools" && steps[1].calls.length).toBe(3);
    expect(steps[1].kind === "tools" && stepSummary(steps[1].calls)).toBe("读取了 2 个文件、运行了 1 条命令");
  });

  test("a turn's reply ends at its last words, once the turn is over", () => {
    const agent = (seq: number): TranscriptItem => ({ kind: "agent", seq: BigInt(seq), text: "x", at: undefined });
    const turn = (seq: number): TranscriptItem => ({ kind: "turn", seq: BigInt(seq), turn: 1, at: undefined, asker: "" });
    const steps = groupSteps([turn(1), agent(2), tool(3, "shell", "ls"), agent(4), tool(5, "edit", "a.ts"), turn(6), agent(7), tool(8, "shell", "ls"), agent(9)]);
    expect([...replyEnds(steps, true)]).toEqual([4n]);
    expect([...replyEnds(steps, false)]).toEqual([4n, 9n]);
  });

  test("a finished turn's words: its messages and its whole reply, by its reply's last words (工单 #248)", () => {
    const agent = (seq: number, text: string): TranscriptItem => ({ kind: "agent", seq: BigInt(seq), text, at: undefined });
    const user = (seq: number, text: string): TranscriptItem => ({ kind: "user", seq: BigInt(seq), text, at: undefined, from: "owner", fromName: "" });
    const turn = (seq: number, n: number): TranscriptItem => ({ kind: "turn", seq: BigInt(seq), turn: n, at: undefined, asker: "" });
    const steps = groupSteps([
      turn(1, 1), user(2, "先写文件"), agent(3, "好的\n"), tool(4, "edit", "a.ts"), user(5, "顺便加测试"), agent(6, "\n写好了"),
      turn(7, 2), user(8, "再跑一次"), agent(9, "在跑"),
    ]);
    expect([...turnTexts(steps, true)]).toEqual([[6n, { prompt: "先写文件\n\n顺便加测试", reply: "好的\n\n写好了" }]]);
    const all = turnTexts(steps, false);
    expect(all.get(9n)).toEqual({ prompt: "再跑一次", reply: "在跑" });
    expect(turnCopyText(all.get(9n)!, "提问：", "回答：")).toBe("提问：\n\n再跑一次\n\n回答：\n\n在跑");
    expect(turnCopyText({ prompt: "", reply: "自己起的" }, "提问：", "回答：")).toBe("回答：\n\n自己起的");
  });

  test("a call in Chinese words, without the agent's tool name", () => {
    expect(toolVerb(call("edit", "x"), false)).toBe("已编辑");
    expect(toolVerb(call("shell", "x"), true)).toBe("正在运行");
    expect(toolVerb(call("shell", "x", { decision: "deny" }), false)).toBe("已拒绝");
    expect(toolObject(call("edit", "Write hello.txt", { name: "edit" }))).toBe("hello.txt");
    expect(toolObject(call("shell", "Bash go test ./...", { name: "Bash" }))).toBe("go test ./...");
    expect(toolObject(call("shell", "echo ran > ran.txt"))).toBe("echo ran > ran.txt");
    expect(toolObject(call("other", "", { name: "Task" }))).toBe("Task");
    expect(stepSummary([{ call: call("shell", "x", { decision: "deny" }) }, { call: call("weird", "y") }])).toBe("拒绝了 1 个操作、使用了 1 个工具");
  });

  test("a turn's time line only for the first turn and after half an hour", () => {
    const t = (min: number) => new Date(now.getTime() + min * 60_000);
    expect(turnTimeLine(t(-10), undefined, now)).toMatch(/^今天 \d\d:\d\d$/);
    expect(turnTimeLine(t(-5), t(-10), now)).toBeNull();
    expect(turnTimeLine(t(-5), t(-60), now)).toMatch(/^今天 /);
    expect(turnTimeLine(t(-24 * 60), undefined, now)).toMatch(/^昨天 /);
  });

  test("parseChecklist keeps leaf checkboxes only and strips bold/code markers (#209)", () => {
    const md = [
      "- [ ] **Phase 1**: Setup",
      "  - [x] Read `config.ts`",
      "  - [/] Update **schema**",
      "- [ ] Phase 2: Verify",
      "1. [-] Run `pnpm test`",
      "2) [X] Check types",
    ].join("\n");
    expect(parseChecklist(md)).toEqual([
      { title: "Read config.ts", status: "complete" },
      { title: "Update schema", status: "running" },
      { title: "Phase 2: Verify", status: "pending" },
      { title: "Run pnpm test", status: "running" },
      { title: "Check types", status: "complete" },
    ]);
  });

  test("parseUpdateSteps and extractSessionChecklist track latest turn progress (#209)", () => {
    const upd = parseUpdateSteps([
      {
        type: "PLANNER_RESPONSE",
        step_index: 4,
        created_at: "2026-11-30T10:00:00Z",
        tool_calls: [
          {
            name: "mcp:update_steps",
            args: {
              steps: JSON.stringify([
                { title: "Inspect", status: "done" },
                { title: "Patch", status: "in_progress" },
              ]),
            },
          },
        ],
      },
    ]);
    expect(upd.tasks).toEqual([
      { title: "Inspect", status: "complete" },
      { title: "Patch", status: "running" },
    ]);
    expect(upd.stepIndex).toBe(4);

    const events = [
      create(SessionEventSchema, { seq: 1n, kind: { case: "turnStarted", value: { turn: 1 } } }),
      create(SessionEventSchema, { seq: 2n, kind: { case: "agentMessage", value: { text: "- [x] Old 1\n- [x] Old 2" } } }),
      create(SessionEventSchema, { seq: 3n, kind: { case: "turnStarted", value: { turn: 2 } } }),
      create(SessionEventSchema, { seq: 4n, kind: { case: "agentMessage", value: { text: "- [ ] Only one" } } }),
    ];
    expect(extractSessionChecklist(events)).toBeUndefined();

    const withChecklist = [
      ...events,
      create(SessionEventSchema, { seq: 5n, kind: { case: "agentMessage", value: { text: "- [x] Step A\n- [/] Step B\n- [ ] Step C" } } }),
    ];
    expect(extractSessionChecklist(withChecklist)).toEqual({
      items: [
        { title: "Step A", status: "complete" },
        { title: "Step B", status: "running" },
        { title: "Step C", status: "pending" },
      ],
      completed: 1,
      total: 3,
      percent: 33,
      status: "running",
    });

    // Live draft overrides earlier message in the same turn.
    expect(extractSessionChecklist(withChecklist, "- [x] Step A\n- [x] Step B\n- [x] Step C")).toMatchObject({
      completed: 3,
      total: 3,
      percent: 100,
      status: "complete",
    });
  });
});
