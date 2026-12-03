import { describe, expect, test } from "vitest";
import {
  admitAttachments, attachmentKind, attachmentNote, attachmentNotes, freshFiles, longPaste, maxAttachments, pasteAttaches, pastedAsText, pastedFileName, shownAsImage, sizeText, withPasted,
} from "./attachments";

const f = (name: string, type: string, size = 10) => ({ name, type, size });

describe("attachments (工单 #91)", () => {
  test("images, audio and every other file, by type or, without one, by name", () => {
    expect(attachmentKind(f("shot.png", "image/png"))).toBe("image");
    expect(attachmentKind(f("memo.m4a", "audio/x-m4a"))).toBe("audio");
    expect(attachmentKind(f("memo.m4a", ""))).toBe("audio");
    expect(attachmentKind(f("notes.txt", "text/plain"))).toBe("file");
    expect(attachmentKind(f("build.tar.gz", ""))).toBe("file");
  });

  test("an image is shown as one when the agent can look at it; otherwise it gets the file, said so", () => {
    expect(shownAsImage(f("a.png", "image/png", 3 << 20))).toBe(true);
    expect(attachmentNote(f("a.png", "image/png", 4 << 20))).toMatch(/3\.5 MB/);
    expect(attachmentNote(f("a.heic", "image/heic"))).not.toBe("");
    expect(attachmentNote(f("a.txt", "text/plain"))).toBe("");
  });

  test("an agent that takes no images: every picture is said to go as a file, once, before it is sent (工单 #240)", () => {
    expect(attachmentNote(f("a.png", "image/png"), false)).toMatch(/不能直接看图片/);
    expect(attachmentNote(f("a.txt", "text/plain"), false)).toBe("");
    expect(attachmentNotes([f("a.png", "image/png"), f("b.jpg", "image/jpeg"), f("c.txt", "text/plain")], false)).toEqual([attachmentNote(f("a.png", "image/png"), false)]);
    expect(attachmentNotes([f("a.png", "image/png"), f("c.txt", "text/plain")])).toEqual([]);
  });

  test("what does not fit is refused by kind and name; the rest is taken", () => {
    const have = Array.from({ length: maxAttachments - 1 }, (_, i) => f(`${i}.txt`, "text/plain"));
    const r = admitAttachments(have, [f("one.png", "image/png"), f("two.mp3", "audio/mpeg")]);
    expect(r.take.map((x) => x.name)).toEqual(["one.png"]);
    expect(r.refused).toEqual([expect.stringContaining("two.mp3")]);
    expect(r.refused[0]).toMatch(/^音频/);
    const big = admitAttachments([], [f("huge.zip", "application/zip", 33 << 20), f("small.txt", "text/plain")]);
    expect(big.take.map((x) => x.name)).toEqual(["small.txt"]);
    expect(big.refused[0]).toContain("32 MB");
  });

  test("sizes as people read them", () => {
    expect([sizeText(820), sizeText(12 * 1024), sizeText(3.4 * 1024 * 1024), sizeText(32 << 20)]).toEqual(["820 B", "12 KB", "3.4 MB", "32 MB"]);
  });
});

describe("paste and drop (工单 #143)", () => {
  test("a screenshot attaches; words copied with a picture of them paste as the words; files copied attach", () => {
    expect(pasteAttaches("", 1, [""])).toBe(true);
    expect(pasteAttaches("收入\t123\n成本\t45", 1, [""])).toBe(false);
    expect(pasteAttaches("report.pdf", 1, ["/home/me/report.pdf"])).toBe(true);
    expect(pasteAttaches("hello", 0, [])).toBe(false);
  });
  test("the same file twice goes once", () => {
    const a = { name: "a.png", type: "image/png", size: 3 };
    const b = { name: "b.png", type: "image/png", size: 3 };
    expect(freshFiles([a], [{ ...a }, b, { ...b }])).toEqual([b]);
    expect(freshFiles([a], [{ ...a, size: 4 }])).toHaveLength(1);
  });
});

describe("long paste (工单 #182)", () => {
  test("more than 5000 characters pasted at once go as a file; 5000 stay words", () => {
    expect(longPaste("a".repeat(5000))).toBe(false);
    expect(longPaste("a".repeat(5001))).toBe(true);
    expect(longPaste("")).toBe(false);
  });

  test("up to 20000 characters can be put back as words", () => {
    expect(pastedAsText("a".repeat(20000))).toBe(true);
    expect(pastedAsText("a".repeat(20001))).toBe(false);
  });

  test("put back at the end of the box, on a line of its own", () => {
    expect(withPasted("", "long")).toBe("long");
    expect(withPasted("see this", "long")).toBe("see this\nlong");
    expect(withPasted("see this\n", "long")).toBe("see this\nlong");
  });

  test("named pasted-text.txt, then -2 for other words; the same words pasted again go once", () => {
    const a = "a".repeat(6000);
    const b = "b".repeat(6000);
    expect(pastedFileName([], a)).toBe("pasted-text.txt");
    const have = [{ name: "pasted-text.txt", pasted: a }];
    expect(pastedFileName(have, a)).toBeNull();
    expect(pastedFileName(have, b)).toBe("pasted-text-2.txt");
    expect(pastedFileName([...have, { name: "pasted-text-2.txt", pasted: b }], "c".repeat(6000))).toBe("pasted-text-3.txt");
    // A file of that name picked by the owner is not taken for a paste, and its name is not reused.
    expect(pastedFileName([{ name: "pasted-text.txt" }], a)).toBe("pasted-text-2.txt");
  });
});
