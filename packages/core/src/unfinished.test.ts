import { create } from "@bufbuild/protobuf";
import {
  ReceiptRecipient_State,
  ReceiptRecipientSchema,
  SessionStatus,
  TurnUnfinishedSchema,
  UnfinishedReason_Kind,
} from "@aide/proto/session";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { i18n } from "./i18n";
import { session } from "./testing";
import {
  receiptKindTitle,
  receiptStateTitle,
  unfinishedChip,
  unfinishedLine,
  unfinishedNote,
  unfinishedReasons,
  unfinishedShown,
  unfinishedTitle,
} from "./unfinished";

// 工单 #277: a turn that ended without its work done, and where its receipt went.

const ended = (status: SessionStatus, reasons: [UnfinishedReason_Kind, string][]) => {
  const s = session("s", status);
  s.unfinished = create(TurnUnfinishedSchema, { turn: 1, reasons: reasons.map(([kind, detail]) => ({ kind, detail })) });
  return s;
};

describe("unfinished", () => {
  test("shown between turns, not while one runs; background work is the background tip's", () => {
    const s = ended(SessionStatus.IDLE, [
      [UnfinishedReason_Kind.BACKGROUND, "采集端分支任务"],
      [UnfinishedReason_Kind.SAYS_UNFINISHED, "两个分支任务还在跑。"],
    ]);
    expect(unfinishedReasons(s)).toHaveLength(2);
    expect(unfinishedShown(s).map((r) => r.kind)).toEqual([UnfinishedReason_Kind.SAYS_UNFINISHED]);
    expect(unfinishedReasons(ended(SessionStatus.RUNNING, [[UnfinishedReason_Kind.SAYS_UNFINISHED, "x"]]))).toEqual([]);
    expect(unfinishedShown(ended(SessionStatus.IDLE, [[UnfinishedReason_Kind.BACKGROUND, "x"]]))).toEqual([]);
    expect(unfinishedReasons(session("s", SessionStatus.IDLE))).toEqual([]);
  });

  test("its words", () => {
    const line = (kind: UnfinishedReason_Kind, detail: string) => unfinishedLine(ended(SessionStatus.IDLE, [[kind, detail]]).unfinished!.reasons[0]);
    expect(unfinishedChip()).toBe("未做完");
    expect(unfinishedTitle()).toBe("这一轮结束了，但活没干完");
    expect(line(UnfinishedReason_Kind.SAYS_UNFINISHED, "两个分支任务还在跑。")).toBe("它自己说还没做完：两个分支任务还在跑。");
    expect(line(UnfinishedReason_Kind.OUTPUTS_MISSING, "out/a.md, out/b.md")).toBe("约定的产物缺：out/a.md、out/b.md");
    expect(line(UnfinishedReason_Kind.NO_PULL_REQUEST, "aide/s_1")).toBe("约定要开 PR，分支 aide/s_1 上没有");
    expect(line(UnfinishedReason_Kind.NO_PULL_REQUEST, "")).toBe("约定要开 PR，但它在项目目录里干活，没有自己的分支");
    expect(line(UnfinishedReason_Kind.BACKGROUND_STOPPED, "verify")).toBe("后台任务随进程停止，不会再唤醒会话：verify");
    expect(unfinishedNote()).toBe("要它接着做，就发一条消息。");
  });

  test("the receipt's states and kinds", () => {
    const r = (state: ReceiptRecipient_State) => create(ReceiptRecipientSchema, { state });
    expect(receiptStateTitle(r(ReceiptRecipient_State.SENT))).toBe("已送达");
    expect(receiptStateTitle(r(ReceiptRecipient_State.WAITING))).toBe("等待中继");
    expect(receiptStateTitle(r(ReceiptRecipient_State.DROPPED))).toBe("投递失败");
    expect(receiptStateTitle(r(ReceiptRecipient_State.HANDLED))).toBe("已读并汇报");
    expect(receiptKindTitle("turn_unfinished")).toBe("未做完");
    expect(receiptKindTitle("turn_done")).toBe("完成");
  });

  describe("in English", () => {
    beforeAll(() => i18n.changeLanguage("en"));
    afterAll(() => i18n.changeLanguage("zh-CN"));
    test("its words", () => {
      expect(unfinishedTitle()).toBe("This turn ended, but the work isn't done");
      expect(receiptKindTitle("turn_unfinished")).toBe("Unfinished");
    });
  });
});
