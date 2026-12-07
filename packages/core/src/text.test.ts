import { create } from "@bufbuild/protobuf";
import { FailureKind, FailureSchema, SessionStatus } from "@aide/proto/session";
import { describe, expect, test } from "vitest";
import { agoText, clockText, elapsedSeconds, failureAdvice, failureHeadline, failureLine, listTime, minutesLeft, modelSwitchHelps, phaseText, retryableFailure, shortTime, tokensText, toolSummary } from "./text";
import { at, now, progressOf, session } from "./testing";

describe("text", () => {
  test("times", () => {
    expect(shortTime(at(-3600), now)).toBe("14:42");
    expect(shortTime(at(-86400), now)).toBe("昨天");
    expect(shortTime(at(-3 * 86400), now)).toBe("周五");
    expect(shortTime(at(-20 * 86400), now)).toBe("9月29日");
    expect(agoText(at(-30), now)).toBe("刚刚");
    expect(agoText(at(-12 * 60), now)).toBe("12 分钟前");
    expect(agoText(at(-3 * 3600), now)).toBe("3 小时前");
    expect(agoText(at(-86400), now)).toBe("昨天 15:42");
    expect([clockText(252), clockText(3723), clockText(-5)]).toEqual(["4:12", "1:02:03", "0:00"]);
    // Counted in wall-clock seconds: two clocks started at different milliseconds change on the same boundary.
    const t0 = (ms: number) => new Date(Date.UTC(2026, 9, 26, 8, 0, 0) + ms);
    expect([elapsedSeconds(t0(900), t0(1_999)), elapsedSeconds(t0(100), t0(1_999))]).toEqual([1, 1]);
    expect([elapsedSeconds(t0(900), t0(2_000)), elapsedSeconds(t0(100), t0(2_000))]).toEqual([2, 2]);
    expect([tokensText(412_000), tokensText(1_800_000), tokensText(12)]).toEqual(["412K", "1.8M", "12"]);
    expect(minutesLeft(at(21 * 60 + 5), now)).toBe("还剩 22 分钟");
  });

  test("a failure is told of the coding agent, every kind in its own words", () => {
    expect(failureHeadline(FailureKind.START_FAILED, "Codex")).toBe("Codex 未能启动");
    expect(failureHeadline(FailureKind.AUTH, "Claude Code")).toBe("Claude Code 未登录");
    // 工单 #182: an agent's own settings file is invalid — said as such, with what to do, not "couldn't start".
    expect(failureHeadline(FailureKind.SETTINGS_INVALID, "Claude Agent")).toBe("Claude Agent 的设置文件有误，没有启动");
    expect(failureAdvice({ kind: FailureKind.SETTINGS_INVALID, message: "x" } as never, "Claude Agent")).toContain("在那台机器上修好这个文件");
    // 工单 #183: Antigravity's sign-in is a button in Aide, not a terminal.
    expect(failureAdvice({ kind: FailureKind.AUTH, message: "x" } as never, "Antigravity", "antigravity")).toContain("登录 Antigravity");
    // 工单 #249: stopped by the machine's memory guard — said as such, not "quit unexpectedly".
    expect(failureHeadline(FailureKind.MEMORY_LIMIT, "Codex")).toBe("Codex 用的内存超过上限，被内存护栏停下了");
    expect(failureAdvice({ kind: FailureKind.MEMORY_LIMIT, message: "x" } as never, "Codex")).toContain("机器和其他任务照常运行");
    expect(failureHeadline(FailureKind.UNSPECIFIED, "Codex")).toBe("Codex 出了个内部错误");
    const kinds = Object.values(FailureKind).filter((k): k is FailureKind => typeof k === "number" && k !== FailureKind.UNSPECIFIED && k !== FailureKind.INTERRUPTED && k !== FailureKind.UNKNOWN);
    expect(kinds.filter((k) => failureHeadline(k, "Codex") === "Codex 出了个内部错误")).toEqual([]);
  });

  test("a failure names the provider the machine found, and only then (工单 #105)", () => {
    const noKey = create(FailureSchema, { kind: FailureKind.MISSING_CREDENTIALS, provider: "DeepSeek", message: "llm-deepseek: no API key" });
    expect(failureHeadline(noKey.kind, "DSH", noKey.provider)).toBe("DSH 还没配 DeepSeek 的密钥");
    expect(failureAdvice(noKey, "DSH")).toBe("在 DSH 的模型设置里填好 DeepSeek 的密钥。");
    const unnamed = create(FailureSchema, { kind: FailureKind.MISSING_CREDENTIALS, message: "no API key" });
    expect(failureHeadline(unnamed.kind, "DSH", unnamed.provider)).toBe("DSH 还没配模型服务的密钥");
    expect(failureAdvice(unnamed, "DSH")).toBe("在 DSH 的模型设置里填好密钥。");
    expect(failureHeadline(FailureKind.NETWORK, "DSH", "DeepSeek")).toBe("DSH 连不上 DeepSeek");
    expect(failureHeadline(FailureKind.RATE_LIMIT, "DSH", "DeepSeek")).toBe("DSH 被 DeepSeek 限流了");
    expect(failureHeadline(FailureKind.TIMEOUT, "DSH", "DeepSeek")).toBe("本轮执行已超时");
    expect(failureHeadline(FailureKind.UNKNOWN, "DSH", "")).toBe("DSH 出了个内部错误");
    const s = session("s", SessionStatus.IDLE);
    progressOf(s).lastFailure = noKey;
    expect(failureLine(s)).toBe("Claude Code 还没配 DeepSeek 的密钥");
    expect(failureLine(session("t", SessionStatus.IDLE))).toBe("");
  });

  test("the session list's time is relative today and short after", () => {
    expect(listTime(at(-30), now)).toBe("刚刚");
    expect(listTime(at(-12 * 60), now)).toBe("12 分钟前");
    expect(listTime(at(-3 * 3600), now)).toBe("3 小时前");
    expect(listTime(at(-86400), now)).toBe("昨天");
    expect(listTime(at(-3 * 86400), now)).toBe("周五");
    expect(listTime(at(-20 * 86400), now)).toBe("9月29日");
  });

  test("a missing worktree base explains which ref failed and how to retry", () => {
    const failure = create(FailureSchema, { kind: FailureKind.BASE_REF_UNAVAILABLE, message: 'Project "movieclaw": base ref "ios-v0.12.2" unavailable.' });
    expect(failureHeadline(failure.kind, "Codex")).toBe("无法创建工作目录：找不到基准引用");
    expect(failureAdvice(failure)).toBe(`${failure.message} 请确认基准引用名称，以及项目的远端仓库里有这个分支或 tag（机器会从那里拉取），再在这个任务里发一条消息，重试原来的请求。`);
  });

  test("a morning hour has two digits", () => {
    expect(shortTime(new Date(2026, 9, 19, 9, 5), now)).toBe("09:05");
  });

  test("tokens round as printf does", () => {
    expect([tokensText(1_250_000n), tokensText(1_750_000n), tokensText(1_050_000n), tokensText(999_999)]).toEqual([
      "1.2M",
      "1.8M",
      "1.1M",
      "999K",
    ]);
  });

  test("phase", () => {
    const s = session("s", SessionStatus.RUNNING);
    expect(phaseText(s)).toBe("思考中");
    progressOf(s).currentTool = "Edit: /tmp/wt/s/internal/session/store_test.go";
    progressOf(s).phase = "editing";
    expect(phaseText(s)).toBe("编辑 internal/session/store_test.go");
    progressOf(s).currentTool = "Bash: go test ./...";
    progressOf(s).phase = "running_shell";
    expect(phaseText(s)).toBe("执行 go test ./...");
    expect(phaseText(session("q", SessionStatus.QUEUED))).toBe("排队中");
    const held = session("m", SessionStatus.QUEUED);
    progressOf(held).phase = "queued_low_memory";
    expect(phaseText(held)).toBe("排队中 · 系统内存不足，内存释放后自动开始");
  });

  test("a tool with nothing after its name", () => {
    const s = session("s", SessionStatus.RUNNING);
    progressOf(s).currentTool = "Bash:";
    progressOf(s).phase = "running_shell";
    expect(phaseText(s)).toBe("执行 Bash");
    progressOf(s).currentTool = "Read: a:b";
    progressOf(s).phase = "";
    expect(phaseText(s)).toBe("Read a:b");
  });

  test("a command run through a shell", () => {
    expect(toolSummary("/bin/zsh -lc 'go test ./...'", "s")).toBe("go test ./...");
    expect(toolSummary("bash -c 'ls /tmp/wt/s/docs'", "s")).toBe("ls docs");
  });
});

// 工单 #182: what a failed turn offers — another try where it can get past, another model where that can.
describe("failure actions", () => {
  test("retry: passing trouble, not a quota, sign-in or model", () => {
    for (const k of [FailureKind.NETWORK, FailureKind.RATE_LIMIT, FailureKind.PROVIDER_ERROR, FailureKind.AGENT_CRASHED, FailureKind.STALLED, FailureKind.TIMEOUT, FailureKind.LIMIT_REACHED]) expect(retryableFailure(k)).toBe(true);
    for (const k of [FailureKind.QUOTA, FailureKind.AUTH, FailureKind.MODEL_UNAVAILABLE, FailureKind.INVALID_REQUEST, FailureKind.REFUSED, FailureKind.SETTINGS_INVALID]) expect(retryableFailure(k)).toBe(false);
  });
  test("another model: its service's trouble, the model, the context", () => {
    expect(modelSwitchHelps(FailureKind.MODEL_UNAVAILABLE)).toBe(true);
    expect(modelSwitchHelps(FailureKind.CONTEXT_OVERFLOW)).toBe(true);
    expect(modelSwitchHelps(FailureKind.AUTH)).toBe(false);
    expect(modelSwitchHelps(FailureKind.SETTINGS_INVALID)).toBe(false);
  });
});
