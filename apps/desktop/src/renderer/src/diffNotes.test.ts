import { test } from "node:test";
import assert from "node:assert/strict";
import { anchorOf, draftText, fileNamed, followOutbox, forgetNotes, groupByDir, keepTyped, loadNotes, noteOn, notesMessage, parseDiff, notesToSend, reanchor, saveNotes, splitPath, unquote, type DiffNote, type NoteDraft } from "./diffNotes.ts";

const diff = [
  "diff --git a/src/app.ts b/src/app.ts",
  "index 1111111..2222222 100644",
  "--- a/src/app.ts",
  "+++ b/src/app.ts",
  "@@ -1,4 +1,5 @@",
  " const a = 1;",
  "-const b = 2;",
  "+const b = 3;",
  "+--- not a header",
  " const c = 4;",
  " export { a };",
  "@@ -10 +11 @@ function x() {",
  "-  return 1",
  "+  return 2",
  "\\ No newline at end of file",
  "diff --git a/new file.md b/new file.md",
  "new file mode 100644",
  "index 0000000..3333333",
  "--- /dev/null",
  "+++ b/new file.md",
  "@@ -0,0 +1,2 @@",
  "+# Title",
  "+",
  "diff --git a/old.txt b/old.txt",
  "deleted file mode 100644",
  "--- a/old.txt",
  "+++ /dev/null",
  "@@ -1 +0,0 @@",
  "-gone",
  "diff --git a/a.txt b/b.txt",
  "similarity index 90%",
  "rename from a.txt",
  "rename to b.txt",
  "diff --git a/logo.png b/logo.png",
  "new file mode 100644",
  "GIT binary patch",
  "literal 3",
  "KcmZQz00031",
  "",
  "",
].join("\n");

test("a unified diff parses into files with numbered lines and their counts", () => {
  const files = parseDiff(diff);
  assert.deepEqual(files.map((f) => [f.path, f.status, f.adds, f.dels, f.binary]), [
    ["src/app.ts", "modified", 3, 2, false],
    ["new file.md", "added", 2, 0, false],
    ["old.txt", "deleted", 0, 1, false],
    ["b.txt", "renamed", 0, 0, false],
    ["logo.png", "added", 0, 0, true],
  ]);
  const [h1, h2] = files[0].hunks;
  assert.deepEqual(h1.lines, [
    { kind: "ctx", text: "const a = 1;", oldNo: 1, newNo: 1 },
    { kind: "del", text: "const b = 2;", oldNo: 2 },
    { kind: "add", text: "const b = 3;", newNo: 2 },
    // A line that starts like a file header is still the hunk's: it is read by its counts.
    { kind: "add", text: "--- not a header", newNo: 3 },
    { kind: "ctx", text: "const c = 4;", oldNo: 3, newNo: 4 },
    { kind: "ctx", text: "export { a };", oldNo: 4, newNo: 5 },
  ]);
  assert.equal(h2.header, "@@ -10 +11 @@ function x() {");
  assert.deepEqual(h2.lines.map((l) => [l.kind, l.oldNo, l.newNo]), [["del", 10, undefined], ["add", undefined, 11], ["meta", undefined, undefined]]);
  assert.deepEqual(files[1].hunks[0].lines.map((l) => l.text), ["# Title", ""]);
  assert.equal(files[3].oldPath, "a.txt");
});

test("a diff cut short keeps what it has", () => {
  const cut = diff.slice(0, diff.indexOf("+const b = 3;") + 6);
  const files = parseDiff(cut);
  assert.equal(files.length, 1);
  assert.deepEqual(files[0].hunks[0].lines.map((l) => l.text), ["const a = 1;", "const b = 2;", "const"]);
  assert.deepEqual(parseDiff(""), []);
});

test("git's quoted paths, non-ASCII ones as octal UTF-8 bytes", () => {
  assert.equal(unquote('"\\346\\224\\271\\345\\212\\250.md"'), "改动.md");
  assert.equal(unquote('"a\\tb\\"c"'), 'a\tb"c');
  assert.equal(unquote("plain"), "plain");
  const files = parseDiff(['diff --git "a/\\346\\224\\271.md" "b/\\346\\224\\271.md"', "new file mode 100644", "--- /dev/null", '+++ "b/\\346\\224\\271.md"', "@@ -0,0 +1 @@", "+x", ""].join("\n"));
  assert.equal(files[0].path, "改.md");
});

const note = (over: Partial<DiffNote>): DiffNote => ({ id: "n", path: "src/app.ts", side: "new", line: 2, text: "const b = 3;", body: "why 3?", resolved: false, stale: false, at: 0, ...over });

test("a note goes on a removed line's old number, any other line's new one", () => {
  const [f] = parseDiff(diff);
  const [ctx, del, add] = f.hunks[0].lines;
  assert.deepEqual(anchorOf(f, del), { path: "src/app.ts", side: "old", line: 2, text: "const b = 2;" });
  assert.deepEqual(anchorOf(f, add), { path: "src/app.ts", side: "new", line: 2, text: "const b = 3;" });
  assert.deepEqual(anchorOf(f, ctx), { path: "src/app.ts", side: "new", line: 1, text: "const a = 1;" });
  assert.equal(anchorOf(f, f.hunks[1].lines[2]), undefined);
});

test("notes follow their line's text when lines move, and go stale (kept) when it is gone", () => {
  const files = parseDiff(diff);
  const kept = note({});
  assert.equal(reanchor([kept], files)[0], kept, "unchanged notes are the same objects");
  // Two lines were added above it: found again at its new number.
  const moved = parseDiff(diff.replace("@@ -1,4 +1,5 @@\n const a = 1;", "@@ -1,4 +1,7 @@\n+// one\n+// two\n const a = 1;"));
  assert.deepEqual(reanchor([note({})], moved)[0], note({ line: 4 }));
  // The nearest of two lines with its text.
  const twice = parseDiff(["diff --git a/x b/x", "--- a/x", "+++ b/x", "@@ -1,0 +1,9 @@", ...Array.from({ length: 9 }, (_, i) => (i === 1 || i === 7 ? "+}" : `+l${i}`)), ""].join("\n"));
  assert.equal(reanchor([note({ path: "x", text: "}", line: 7 })], twice)[0].line, 8);
  assert.equal(reanchor([note({ path: "x", text: "}", line: 3 })], twice)[0].line, 2);
  // Its line changed, or its file has no changes left: stale, its place kept, and found again if the line comes back.
  const stale = reanchor([note({}), note({ id: "m", path: "gone.ts" })], parseDiff(diff.replace("+const b = 3;", "+const b = 4;")));
  assert.deepEqual(stale.map((n) => [n.stale, n.line]), [[true, 2], [true, 2]]);
  assert.deepEqual(reanchor(stale, files).map((n) => n.stale), [false, true]);
  // Removed lines are found on the old side.
  assert.equal(reanchor([note({ side: "old", text: "const b = 2;", line: 9 })], files)[0].line, 2);
});

test("a note on a file since renamed takes the new path: it shows on its line and is sent under that name", () => {
  const body = ["@@ -1,3 +1,3 @@", " one", "-two", "+TWO", " three", ""];
  const [before] = parseDiff(["diff --git a/a.ts b/a.ts", "--- a/a.ts", "+++ b/a.ts", ...body].join("\n"));
  const n = note({ ...anchorOf(before, before.hunks[0].lines[2])! });
  assert.equal(n.path, "a.ts");
  const after = parseDiff(["diff --git a/a.ts b/b.ts", "similarity index 80%", "rename from a.ts", "rename to b.ts", "--- a/a.ts", "+++ b/b.ts", ...body].join("\n"));
  const [moved] = reanchor([n], after);
  assert.deepEqual([moved.path, moved.line, moved.stale], ["b.ts", 2, false]);
  assert.ok(after[0].hunks[0].lines.some((l) => noteOn(moved, after[0], l)), "shown inline");
  assert.equal(notesMessage([moved], "", (x) => x.path).split("\n")[2], "b.ts");
  // Its line gone in the renamed file: stale under the new name; a truncated diff whose last file it is renames it too.
  const changed = parseDiff(["diff --git a/a.ts b/b.ts", "rename from a.ts", "rename to b.ts", "--- a/a.ts", "+++ b/b.ts", "@@ -1,3 +1,3 @@", " one", "-two", "+2", " three", ""].join("\n"));
  assert.deepEqual(reanchor([n], changed).map((x) => [x.path, x.stale]), [["b.ts", true]]);
  assert.deepEqual(reanchor([n], after, false).map((x) => [x.path, x.stale]), [["b.ts", false]]);
});

test("a truncated diff leaves notes on files not (fully) loaded as they were", () => {
  const files = parseDiff(diff).slice(0, 2);
  const out = reanchor([note({ path: "old.txt", text: "gone", side: "old", line: 1 }), note({ path: "new file.md", text: "nope" })], files, false);
  assert.deepEqual(out.map((n) => n.stale), [false, false]);
  assert.deepEqual(reanchor(out, files, true).map((n) => n.stale), [true, true]);
});

test("the open notes go to the agent in one message, by file and line, each with its line quoted", () => {
  const notes = [
    note({ id: "b", path: "src/b.ts", line: 9, text: "  return x;", body: "用常量。\n不要魔数。" }),
    note({ id: "a", line: 2, body: "为什么是 3？" }),
    note({ id: "r", line: 1, text: "const a = 1;", body: "done", resolved: true }),
    note({ id: "o", side: "old", line: 2, text: "const b = 2;", body: "这行别删", stale: true }),
  ];
  const where = (n: DiffNote) => `- ${n.path}:${n.line}（${n.side === "new" ? "新" : "旧"}${n.stale ? "，已过期" : ""}）`;
  assert.equal(
    notesMessage(notes, "请按这些批注修改：", where),
    [
      "请按这些批注修改：",
      "",
      "- src/app.ts:2（旧，已过期）",
      "  > const b = 2;",
      "  这行别删",
      "- src/app.ts:2（新）",
      "  > const b = 3;",
      "  为什么是 3？",
      "- src/b.ts:9（新）",
      "  >   return x;",
      "  用常量。",
      "  不要魔数。",
    ].join("\n"),
  );
});

test("a deleted session's notes are taken off this computer, and only its", () => {
  const kept = new Map<string, string>();
  const was = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) },
  });
  try {
    saveNotes("s1", [note({})]);
    saveNotes("s2", [note({ id: "m" })]);
    forgetNotes("s1");
    assert.deepEqual(loadNotes("s1"), []);
    assert.deepEqual(loadNotes("s2").map((n) => n.id), ["m"]);
  } finally {
    if (was) Object.defineProperty(globalThis, "localStorage", was);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
  // Without storage, nothing is thrown.
  forgetNotes("s2");
});

test("changed files by directory: the top first, then each directory by name, files by name, with their counts (工单 #248)", () => {
  const file = (path: string, adds = 1, dels = 0) => ({ path, oldPath: path, newPath: path, status: "modified" as const, binary: false, adds, dels, hunks: [] });
  const groups = groupByDir([file("src/z.ts", 2, 1), file("README.md"), file("src/a.ts", 3), file("docs/plan.md"), file("src/ui/b.tsx", 1, 4), file("src/a10.ts"), file("src/a2.ts")]);
  assert.deepEqual(groups.map((g) => [g.dir, g.files.map((f) => f.path), g.adds, g.dels]), [
    ["", ["README.md"], 1, 0],
    ["docs", ["docs/plan.md"], 1, 0],
    ["src", ["src/a.ts", "src/a2.ts", "src/a10.ts", "src/z.ts"], 7, 1],
    ["src/ui", ["src/ui/b.tsx"], 1, 4],
  ]);
  assert.deepEqual(splitPath("a/b/c.md"), { dir: "a/b", name: "c.md" });
});

test("the changed file a reply's path names: as written, ./, or the whole path in the worktree (工单 #248)", () => {
  const files = parseDiff(diff);
  assert.equal(fileNamed(files, "src/app.ts")?.path, "src/app.ts");
  assert.equal(fileNamed(files, "./new file.md")?.path, "new file.md");
  assert.equal(fileNamed(files, "/somewhere/worktrees/s1/src/app.ts")?.path, "src/app.ts");
  assert.equal(fileNamed(files, "C:\\work\\s1\\src\\app.ts")?.path, "src/app.ts");
  assert.equal(fileNamed(files, "app.ts"), undefined);
  assert.equal(fileNamed(files, "docs/plan.md"), undefined);
});

test("#291 #9 a note follows the queued message that carries it", () => {
  const base: DiffNote = { id: "a", path: "x.ts", side: "new", line: 1, text: "t", body: "b", resolved: false, stale: false, at: 0, delivery: "sending", outboxId: "q" };
  const notes: DiffNote[] = [base, { ...base, id: "b", outboxId: undefined, delivery: "pending" }];
  // Still queued: only the one not riding on it goes with the next message.
  assert.deepEqual(notesToSend(notes, (id) => id === "q").map((n) => n.id), ["b"]);
  // No longer queued (given up on, or lost): it goes again.
  assert.deepEqual(notesToSend(notes, () => false).map((n) => n.id), ["a", "b"]);
  assert.equal(followOutbox(notes, { q: "delivered" })[0].delivery, "delivered");
  assert.equal(followOutbox(notes, { q: "failed" })[0].delivery, "failed");
  const back = followOutbox(notes, { q: "cancelled" })[0];
  assert.equal(back.delivery, "pending");
  assert.equal(back.outboxId, undefined);
  // Nothing about it changed: the same list back.
  assert.equal(followOutbox(notes, { other: "delivered" }), notes);
  assert.equal(followOutbox(notes, { q: "sending" }), notes);
});

test("#297 #16 a note being written keeps what is typed, for an editor drawn anew as the diff is read again", () => {
  const editing: NoteDraft = { body: "as it was" };
  assert.equal(draftText(editing), "as it was");
  keepTyped(editing, "as it was, and more");
  // Its line moved as a turn ended: the editor drawn there starts from what was typed.
  assert.equal(draftText(editing), "as it was, and more");
  // Emptied on purpose stays empty, not the note as it opened.
  keepTyped(editing, "");
  assert.equal(draftText(editing), "");
  // Another note opened: from its own text.
  assert.equal(draftText({ body: "other" }), "other");
});
