import { describe, expect, test } from "vitest";
import { DRAFT_SYNC_MAX_BYTES, draftCopy, draftToWrite, followDraft } from "./drafts";

describe("a session's draft across devices (工单 #296)", () => {
  test("a later copy is taken while nothing of this device's is unwritten", () => {
    // Written on the phone; the desktop's box holds what it last agreed with.
    expect(followDraft("写到", { text: "写到", at: 100 }, { text: "写到一半", at: 200 })).toEqual({ show: "写到一半", base: { text: "写到一半", at: 200 } });
    // A box this device never followed, empty: takes it.
    expect(followDraft("", undefined, { text: "手机上写的", at: 50 })).toEqual({ show: "手机上写的", base: { text: "手机上写的", at: 50 } });
    // Sent elsewhere: the words that went leave this box too.
    expect(followDraft("写到一半", { text: "写到一半", at: 200 }, { text: "", at: 300 })).toEqual({ show: "", base: { text: "", at: 300 } });
  });

  test("words being typed here are never replaced: they are written next, the last write", () => {
    expect(followDraft("写到一半，正在打", { text: "写到一半", at: 200 }, { text: "别处的", at: 300 })).toEqual({});
    // Never followed, and something typed here: it is this device's own.
    expect(followDraft("本机的", undefined, { text: "别处的", at: 300 })).toEqual({});
  });

  test("an older or the same copy changes nothing; this device's own write coming back is agreed with", () => {
    expect(followDraft("a", { text: "a", at: 300 }, { text: "older", at: 200 })).toEqual({});
    expect(followDraft("a", { text: "a", at: 300 }, { text: "a", at: 300 })).toEqual({});
    expect(followDraft("ab", { text: "a", at: 300 }, { text: "ab", at: 400 })).toEqual({ base: { text: "ab", at: 400 } });
    expect(followDraft("x", undefined, undefined)).toEqual({});
  });

  test("written when changed since the base, and only what the machine keeps", () => {
    expect(draftToWrite("", undefined)).toBe(false);
    expect(draftToWrite("a", undefined)).toBe(true);
    expect(draftToWrite("a", { text: "a", at: 1 })).toBe(false);
    expect(draftToWrite("", { text: "a", at: 1 })).toBe(true);
    expect(draftToWrite("字".repeat(DRAFT_SYNC_MAX_BYTES / 3 + 1), undefined)).toBe(false);
  });

  test("the machine's copy in ms", () => {
    expect(draftCopy(undefined)).toBeUndefined();
    expect(draftCopy({ text: "a", updatedAt: { seconds: 2n, nanos: 345_000_000 } })).toEqual({ text: "a", at: 2345 });
  });
});
