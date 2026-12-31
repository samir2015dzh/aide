import { create, type MessageInitShape } from "@bufbuild/protobuf";
import { SessionEventSchema, SessionStatus, type SessionEvent } from "@aide/proto/session";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import {
  backgroundChip,
  backgroundState,
  backgroundStoppedLine,
  backgroundStoppedTitle,
  backgroundTip,
  backgroundTipNote,
  backgroundWaiting,
  wokenTitle,
} from "./background";
import { i18n } from "./i18n";
import { session } from "./testing";
import { transcript } from "./transcript";

// 工单 #276: work a session's agent left running in the background between turns.

const waiting = (status: SessionStatus, tasks: string[]) => {
  const s = session("s", status);
  s.backgroundTasks = tasks;
  return s;
};

let seq = 0n;
const ev = (kind: MessageInitShape<typeof SessionEventSchema>["kind"]): SessionEvent => create(SessionEventSchema, { seq: ++seq, kind });

describe("background work", () => {
  test("a session waits on its background work between turns, not while a turn runs", () => {
    expect(backgroundWaiting(waiting(SessionStatus.IDLE, ["verify at 21:00"]))).toEqual(["verify at 21:00"]);
    expect(backgroundWaiting(waiting(SessionStatus.RUNNING, ["verify at 21:00"]))).toEqual([]);
    expect(backgroundWaiting(waiting(SessionStatus.IDLE, []))).toEqual([]);
  });

  test("its chip, its state, the tip", () => {
    expect(backgroundChip(1)).toBe("后台 · 1");
    expect(backgroundState(2)).toBe("空闲 · 后台等待 2 项");
    expect(backgroundTip(["verify at 21:00", "watch the build"])).toBe("后台还在跑：verify at 21:00、watch the build");
    expect(backgroundTipNote()).toBe("跑完会话会自己接着做。这段时间进程保留，最长 2 小时。");
  });

  test("the turn it began by itself, and the work stopped with its process, each reason", () => {
    expect(wokenTitle(2)).toBe("后台任务结束，自动续跑 · 第 2 轮");
    expect(wokenTitle(2, "DSH Desktop: 接着做")).toBe("在 DSH Desktop 里接着做了 · 第 2 轮");
    expect(backgroundStoppedTitle()).toBe("后台任务随进程停止，不会再唤醒会话");
    expect(backgroundStoppedLine(["verify at 21:00"], "idle")).toBe("verify at 21:00 · 空闲超过 2 小时，进程已收回。要继续就发一条消息。");
    expect(backgroundStoppedLine(["a", "b"], "released")).toBe("a、b · 进程已停止。要继续就发一条消息。");
    expect(backgroundStoppedLine(["a"], "exited")).toBe("a · 进程已退出。要继续就发一条消息。");
    // A reason this app does not know yet reads as the process having ended.
    expect(backgroundStoppedLine(["a"], "")).toBe("a · 进程已退出。要继续就发一条消息。");
  });

  test("in the conversation: the woken turn says what ended, an ordinary one says nothing of it", () => {
    const items = transcript(
      [
        ev({ case: "turnStarted", value: { turn: 1, asker: "owner" } }),
        ev({ case: "turnCompleted", value: { turn: 1 } }),
        ev({ case: "turnStarted", value: { turn: 2, woken: true, wokenBy: 'Background command "verify at 21:00" completed (exit code 0)' } }),
        ev({ case: "turnCompleted", value: { turn: 2 } }),
        ev({ case: "backgroundStopped", value: { tasks: ["watch the build"], reason: "idle" } }),
      ],
      false,
    );
    expect(items[0]).toEqual({ kind: "turn", seq: items[0].seq, turn: 1, at: undefined, asker: "owner" });
    expect(items[2]).toMatchObject({ kind: "turn", turn: 2, woken: true, wokenBy: 'Background command "verify at 21:00" completed (exit code 0)' });
    expect(items[4]).toMatchObject({ kind: "backgroundStopped", tasks: ["watch the build"], reason: "idle" });
  });

  describe("English", () => {
    beforeAll(async () => {
      await i18n.changeLanguage("en");
    });
    afterAll(async () => {
      await i18n.changeLanguage("zh-CN");
    });

    test("the same, in English", () => {
      expect(backgroundChip(1)).toBe("Background · 1");
      expect(backgroundState(1)).toBe("Idle · waiting on 1 background task");
      expect(backgroundState(2)).toBe("Idle · waiting on 2 background tasks");
      expect(backgroundTip(["a", "b"])).toBe("Still running in the background: a, b");
      expect(wokenTitle(3)).toBe("Background work ended, picked up by itself · turn 3");
      expect(backgroundStoppedLine(["a"], "idle")).toBe("a · Idle over 2 hours, the process was let go. Send a message to go on.");
    });
  });
});
