// A session's changes as the owner reads them (工单 #188): the unified diff its machine sends (GetDiff, `git diff
// --binary` from the session's base to its last turn's snapshot) parsed into files, hunks and numbered lines; the
// owner's notes on those lines, kept on this computer and re-anchored as the diff changes; and the one message that
// sends the open notes to the agent. Pure: the page (session/Changes.tsx) draws and stores.

export type LineKind = "add" | "del" | "ctx" | "meta";

/** One line of a hunk: its text without the leading +/-/space, and its number on each side it is on. */
export type DiffLine = { kind: LineKind; text: string; oldNo?: number; newNo?: number };

export type DiffHunk = { header: string; lines: DiffLine[] };

export type FileStatus = "added" | "deleted" | "renamed" | "modified";

export type DiffFile = {
  /** The path shown and noted: the new one, or the old one of a deleted file. */
  path: string;
  oldPath: string;
  newPath: string;
  status: FileStatus;
  binary: boolean;
  adds: number;
  dels: number;
  hunks: DiffHunk[];
};

/** The changed files of one directory (工单 #248, after hermesh #144): "" is the repository's top. */
export type DirGroup = { dir: string; files: DiffFile[]; adds: number; dels: number };

/** A path's directory and file name. */
export function splitPath(path: string): { dir: string; name: string } {
  const at = path.lastIndexOf("/");
  return at < 0 ? { dir: "", name: path } : { dir: path.slice(0, at), name: path.slice(at + 1) };
}

const byName = (a: string, b: string) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" });

/**
 * The changed files by directory, so a turn's changes read as where they are rather than one long list: the top's
 * first, then each directory by name, its files by name; each with its counts.
 */
export function groupByDir(files: DiffFile[]): DirGroup[] {
  const dirs = new Map<string, DiffFile[]>();
  for (const f of files) {
    const { dir } = splitPath(f.path);
    dirs.set(dir, [...(dirs.get(dir) ?? []), f]);
  }
  return [...dirs.keys()]
    .sort((a, b) => (a === "" ? -1 : b === "" ? 1 : byName(a, b)))
    .map((dir) => {
      const fs = dirs.get(dir)!.sort((a, b) => byName(splitPath(a.path).name, splitPath(b.path).name));
      return { dir, files: fs, adds: fs.reduce((n, f) => n + f.adds, 0), dels: fs.reduce((n, f) => n + f.dels, 0) };
    });
}

/**
 * The changed file a reply's path names (工单 #248: a deliverable's tag opens it here): the same path, or one the
 * worktree's path ends with (a reply may write it whole); undefined when none is.
 */
export function fileNamed(files: DiffFile[], path: string): DiffFile | undefined {
  const p = path.replace(/\\/g, "/").replace(/^\.\//, "");
  return files.find((f) => f.path === p || f.newPath === p) ?? files.find((f) => p.endsWith(`/${f.path}`));
}

const hunkHead = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/;

/**
 * Parses `git diff` output. A hunk is read by its counts, not by its lines' first characters, so a removed line
 * that itself starts with "--" is not taken for a file header; a text cut short (a truncated page) ends with
 * what it has.
 */
export function parseDiff(text: string): DiffFile[] {
  const files: DiffFile[] = [];
  const lines = text.split("\n");
  let f: DiffFile | undefined;
  let h: DiffHunk | undefined;
  let oldLeft = 0;
  let newLeft = 0;
  let oldNo = 0;
  let newNo = 0;
  for (const raw of lines) {
    const l = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
    if (h && f && (oldLeft > 0 || newLeft > 0 || l.startsWith("\\"))) {
      const c = l[0];
      if (c === "+" && newLeft > 0) {
        h.lines.push({ kind: "add", text: l.slice(1), newNo: newNo++ });
        newLeft--;
        f.adds++;
        continue;
      }
      if (c === "-" && oldLeft > 0) {
        h.lines.push({ kind: "del", text: l.slice(1), oldNo: oldNo++ });
        oldLeft--;
        f.dels++;
        continue;
      }
      if ((c === " " || l === "") && oldLeft > 0 && newLeft > 0) {
        h.lines.push({ kind: "ctx", text: l.slice(1), oldNo: oldNo++, newNo: newNo++ });
        oldLeft--;
        newLeft--;
        continue;
      }
      if (c === "\\") {
        h.lines.push({ kind: "meta", text: l.slice(1).trim() });
        continue;
      }
      h = undefined;
    }
    if (l.startsWith("diff --git ")) {
      const [a, b] = headerPaths(l.slice("diff --git ".length));
      f = { path: b || a, oldPath: a, newPath: b, status: "modified", binary: false, adds: 0, dels: 0, hunks: [] };
      files.push(f);
      h = undefined;
      continue;
    }
    if (!f) continue;
    const m = hunkHead.exec(l);
    if (m) {
      oldNo = Number(m[1]);
      newNo = Number(m[3]);
      oldLeft = m[2] === undefined ? 1 : Number(m[2]);
      newLeft = m[4] === undefined ? 1 : Number(m[4]);
      h = { header: l, lines: [] };
      f.hunks.push(h);
    } else if (l.startsWith("new file mode")) f.status = "added";
    else if (l.startsWith("deleted file mode")) f.status = "deleted";
    else if (l.startsWith("rename from ")) (f.oldPath = unquote(l.slice(12))), (f.status = "renamed");
    else if (l.startsWith("rename to ")) (f.newPath = unquote(l.slice(10))), (f.status = "renamed");
    else if (l.startsWith("--- ")) f.oldPath = side(l.slice(4), f.oldPath);
    else if (l.startsWith("+++ ")) f.newPath = side(l.slice(4), f.newPath);
    else if (l.startsWith("Binary files ") || l === "GIT binary patch") f.binary = true;
    f.path = f.status === "deleted" ? f.oldPath : f.newPath || f.oldPath;
  }
  return files;
}

/** A ---/+++ line's path, its a/ or b/ taken off; /dev/null keeps what the header said. */
function side(s: string, was: string): string {
  const p = unquote(s.replace(/\t.*$/, ""));
  if (p === "/dev/null") return was;
  return p.startsWith("a/") || p.startsWith("b/") ? p.slice(2) : p;
}

/** The two paths of a "diff --git" header: quoted ones, or the same path twice (a/x b/x), or split at " b/". */
function headerPaths(s: string): [string, string] {
  if (s.startsWith('"')) {
    const end = quotedEnd(s);
    const a = unquote(s.slice(0, end));
    const rest = s.slice(end + 1);
    return [strip(a), strip(unquote(rest))];
  }
  const half = (s.length - 1) / 2;
  if (Number.isInteger(half) && s.slice(2, half) === s.slice(half + 3) && s.startsWith("a/") && s.slice(half, half + 3) === " b/") {
    const p = s.slice(2, half);
    return [p, p];
  }
  const at = s.indexOf(" b/");
  if (at < 0) return [strip(s), strip(s)];
  return [strip(s.slice(0, at)), strip(unquote(s.slice(at + 1)))];
}

function strip(p: string): string {
  return p.startsWith("a/") || p.startsWith("b/") ? p.slice(2) : p;
}

function quotedEnd(s: string): number {
  for (let i = 1; i < s.length; i++) {
    if (s[i] === "\\") i++;
    else if (s[i] === '"') return i + 1;
  }
  return s.length;
}

const escapes: Record<string, number> = { a: 7, b: 8, t: 9, n: 10, v: 11, f: 12, r: 13, '"': 34, "\\": 92 };

/** Git quotes a path with unusual characters C-style, non-ASCII ones as octal UTF-8 bytes. */
export function unquote(s: string): string {
  if (!s.startsWith('"') || !s.endsWith('"') || s.length < 2) return s;
  const bytes: number[] = [];
  const body = s.slice(1, -1);
  for (let i = 0; i < body.length; i++) {
    const c = body[i];
    if (c !== "\\") {
      bytes.push(...new TextEncoder().encode(c));
      continue;
    }
    const n = body[++i];
    if (/[0-7]/.test(n)) {
      bytes.push(parseInt(body.slice(i, i + 3), 8));
      i += 2;
    } else bytes.push(escapes[n] ?? n.charCodeAt(0));
  }
  return new TextDecoder().decode(new Uint8Array(bytes));
}

// ---------------------------------------------------------------------------
// Notes.

/** The side of the diff a note is on: the new file's lines (added and unchanged), or a removed line of the old. */
export type NoteSide = "new" | "old";

export type DiffNote = {
  id: string;
  path: string;
  side: NoteSide;
  /** Its line's number on that side, as last found. */
  line: number;
  /** Its line's text when the note was written: what finds the line again after the diff changes. */
  text: string;
  body: string;
  resolved: boolean;
  /** Its line is no longer in the diff (工单 #188 「已过期」): kept and listed, never dropped. */
  stale: boolean;
  at: number;
  /** Turn checkpoint this note was written against (工单 #255). */
  turn?: number;
  /** Delivery state when sent back to the agent (工单 #255). */
  delivery?: "pending" | "sending" | "delivered" | "failed";
  /** The queued message that carries it: its delivery follows that message's (工单 #291 #9). */
  outboxId?: string;
};

/** Where a note on this line goes: a removed line's old number, any other line's new one. */
export function anchorOf(file: DiffFile, l: DiffLine): { path: string; side: NoteSide; line: number; text: string } | undefined {
  if (l.kind === "del" && l.oldNo !== undefined) return { path: file.path, side: "old", line: l.oldNo, text: l.text };
  if ((l.kind === "add" || l.kind === "ctx") && l.newNo !== undefined) return { path: file.path, side: "new", line: l.newNo, text: l.text };
  return undefined;
}

/** Whether the note sits on this line of this file. */
export function noteOn(n: DiffNote, file: DiffFile, l: DiffLine): boolean {
  const a = anchorOf(file, l);
  return !n.stale && a !== undefined && a.path === n.path && a.side === n.side && a.line === n.line;
}

function fileOf(files: DiffFile[], path: string): DiffFile | undefined {
  return files.find((f) => f.path === path) ?? files.find((f) => f.newPath === path || f.oldPath === path);
}

/**
 * Finds each note's line in a new diff: the line on its side with its text at its number, or else the one with its
 * text nearest that number; none, and the note is stale (its number kept). `complete` false (a truncated diff):
 * a note whose file is not loaded yet, or is the last one loaded (perhaps cut short), keeps what it was. A note
 * found through a renamed file's old path takes the file's path (工单 #188): noteOn and the message go by it, so the
 * note shows on its line and is sent under the name the file has now.
 */
export function reanchor(notes: DiffNote[], files: DiffFile[], complete = true): DiffNote[] {
  return notes.map((was) => {
    const f = fileOf(files, was.path);
    const n = f && f.path !== was.path ? { ...was, path: f.path } : was;
    if (!complete && (!f || f === files.at(-1))) return n;
    if (!f) return n.stale ? n : { ...n, stale: true };
    let best: number | undefined;
    for (const h of f.hunks)
      for (const l of h.lines) {
        const no = n.side === "new" ? l.newNo : l.oldNo;
        if (no === undefined || l.text !== n.text) continue;
        if (best === undefined || Math.abs(no - n.line) < Math.abs(best - n.line)) best = no;
      }
    if (best === undefined) return n.stale ? n : { ...n, stale: true };
    if (best === n.line && !n.stale) return n;
    return { ...n, line: best, stale: false };
  });
}

/**
 * The note being written, as it opened (body) and as typed since (工单 #297 #16): what is typed is kept on it, so an
 * editor drawn anew (the diff read again as a turn ends moves its line) starts from it, not from the note as it opened.
 */
export type NoteDraft = { body: string; typed?: string };

/** The words an editor of this note starts with. */
export function draftText(d: NoteDraft): string {
  return d.typed ?? d.body;
}

/** Kept as typed, without drawing anything again (a key press draws the editor alone, 工单 #291 #28). */
export function keepTyped(d: NoteDraft, text: string) {
  d.typed = text;
}

/** The open notes in the order a reader goes through the diff: by file, then line. */
export function openNotes(notes: DiffNote[]): DiffNote[] {
  return notes
    .filter((n) => !n.resolved)
    .sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : a.line - b.line || (a.side === b.side ? 0 : a.side === "old" ? -1 : 1)));
}

/**
 * The one message that sends the open notes to the agent: a line saying what it is, then per note its place
 * (`where`, e.g. "- src/a.ts:12（新）"), the line it is on quoted, and the note.
 */
export function notesMessage(notes: DiffNote[], intro: string, where: (n: DiffNote) => string): string {
  const parts = openNotes(notes).map((n) => {
    const body = n.body.trim().split("\n").map((x) => `  ${x}`.trimEnd());
    return [where(n), `  > ${n.text}`.trimEnd(), ...body].join("\n");
  });
  return [intro, "", ...parts].join("\n");
}

// ---------------------------------------------------------------------------
// Kept on this computer: a per-viewer draft, never anything that must last.

const key = (sessionId: string) => `aide.diffnotes.v1.${sessionId}`;

export function loadNotes(sessionId: string): DiffNote[] {
  try {
    const v = JSON.parse(localStorage.getItem(key(sessionId)) ?? "[]");
    return Array.isArray(v) ? v.filter((n) => n && typeof n.id === "string" && typeof n.path === "string") : [];
  } catch {
    return [];
  }
}

/** A deleted session's notes go with it. */
export function forgetNotes(sessionId: string) {
  try {
    localStorage.removeItem(key(sessionId));
  } catch {
    // Nothing kept to remove.
  }
}

export function saveNotes(sessionId: string, notes: DiffNote[]) {
  try {
    if (notes.length === 0) localStorage.removeItem(key(sessionId));
    else localStorage.setItem(key(sessionId), JSON.stringify(notes));
    window.dispatchEvent(new CustomEvent("aide-diffnotes-changed", { detail: sessionId }));
  } catch {
    // Without storage the notes last as long as the page.
  }
}

/** What became of a queued message that carries notes (工单 #291 #9): gone from the queue as echoed, or cancelled. */
export type NotesOutcome = "sending" | "delivered" | "failed" | "cancelled";

/**
 * The notes once their messages moved on (工单 #291 #9): a note follows the queued message that carries it, so it is
 * delivered only once that message went, failed while it failed, and pending again when it was cancelled.
 */
export function followOutbox(notes: DiffNote[], outcomes: Record<string, NotesOutcome>): DiffNote[] {
  let changed = false;
  const next = notes.map((n) => {
    const o = n.outboxId === undefined ? undefined : outcomes[n.outboxId];
    if (o === undefined) return n;
    const was = n.delivery;
    const m: DiffNote =
      o === "cancelled" ? { ...n, delivery: "pending", outboxId: undefined } : { ...n, delivery: o };
    if (was === m.delivery && m.outboxId === n.outboxId) return n;
    changed = true;
    return m;
  });
  return changed ? next : notes;
}

/**
 * The open notes the next message should carry (工单 #291 #9): those not delivered, leaving out any still riding on a
 * message waiting in the queue (`queued`), which goes with them; a failed one's, or one no longer queued, goes again.
 */
export function notesToSend(notes: DiffNote[], queued: (outboxId: string) => boolean): DiffNote[] {
  return openNotes(notes).filter(
    (n) => n.delivery !== "delivered" && !(n.delivery === "sending" && n.outboxId !== undefined && queued(n.outboxId)),
  );
}

/**
 * The open diff notes the owner's next message to the agent carries (工单 #255), as text, and their ids: nothing is
 * marked yet, so a send that fails takes them again (工单 #291 #9; see markNotesSent).
 */
export function pendingNotesForMessage(
  sessionId: string,
  intro: (count: number) => string,
  where: (n: DiffNote) => string,
  queued: (outboxId: string) => boolean = () => false,
): { text: string; ids: string[] } {
  const pending = notesToSend(loadNotes(sessionId), queued);
  if (pending.length === 0) return { text: "", ids: [] };
  return { text: notesMessage(pending, intro(pending.length), where), ids: pending.map((n) => n.id) };
}

/**
 * Marks the notes a message carried once it was handed on (工单 #291 #9): riding on queued message `outboxId` (its
 * delivery then follows that message's, see followOutbox), or delivered outright when there is none to follow.
 */
export function markNotesSent(sessionId: string, ids: readonly string[], outboxId?: string): DiffNote[] {
  const all = loadNotes(sessionId);
  if (ids.length === 0) return all;
  const which = new Set(ids);
  const next = all.map((n) =>
    which.has(n.id) ? { ...n, delivery: outboxId ? ("sending" as const) : ("delivered" as const), outboxId } : n,
  );
  saveNotes(sessionId, next);
  return next;
}
