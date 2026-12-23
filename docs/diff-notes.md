# A session's changes, and notes on their lines

工单 #188. On the desktop app, a session's page shows what the session
changed, and the owner can leave notes on single lines of it and send them
all to the agent as one message. (The idea follows Orca's "Annotate AI
Diff"; no code is shared with it.) Android does not have it yet.

## 1. Where it is

The session page's toolbar has a 「改动」 button (with how many files the
session changed so far, from `SessionProgress.diff_stat`). It opens the
changes over the conversation, clear of the session list when that is
docked; the button again (「回到对话」) goes back. The conversation stays as
it was underneath (its scroll position, a message being written), and
another session opens on its conversation.

Code: `apps/desktop/src/renderer/src/session/Changes.tsx` (the view),
`apps/desktop/src/renderer/src/diffNotes.ts` (parsing, notes, the message;
pure, tested by `diffNotes.test.ts`), `apps/desktop/e2e/diffnotes.spec.ts`.

## 2. What diff it shows

`LocalService.GetDiff` (the machine's `SessionService.GetDiff`) with turn 0:
`git diff --binary` from the session's base commit to the snapshot of its
last turn that has one. So:

- The changes are those of the turns that have **ended**. What the agent
  writes during a turn shows once the turn ends; the view reads the diff
  again whenever the session's state or turn count changes, and on its
  refresh button.
- A session whose project is not a git repository (no base commit) gets an
  empty answer: the view says there is nothing to compare against.
- An **in-place** session has no snapshots (工单 #314). The owner is shown
  what differs, in the folder of the git repository it works in as that
  stands now (untracked files included), from the repository's last commit
  before the session began: whoever changed it, committed or not. The view
  names the repository (`GetDiffResponse.repository`). It is the one the
  project's folder is in or, when all of the session's edits were elsewhere
  or that folder is in none, the one its tool calls name: the last it edited
  a file in, else the last its commands went to (`cd`, `git -C`); others it
  edited files in are named too (`other_repositories`). Nothing is written
  in the repository: untracked files are marked in a copy of its index. No
  turns to pick. Anyone but the owner is refused, as before.
- When there is nothing to read, the machine says why, and the view shows
  it in place of the changes: `review_not_git` (the folder is no repository
  and the session worked in no other), `review_folder_gone`,
  `review_git_failed` (with git's own words), or a snapshot's own reasons.
  The phone offers 「重试」 only where trying again could help (not for
  `FailedPrecondition`).
- A diff over 10 MiB comes in pages: `truncated` and `next_offset`. The view
  shows what it has and 「加载更多」 asks for the next page with `offset`
  (`LocalService.GetDiffRequest.offset`, added for this; it was on the
  machine's request only). The machine ends a page before a character cut
  in two, as a page is a proto string.

The files are listed with their +/− counts and kind (new, deleted,
renamed, binary); a diff of up to six files opens all of them, a larger one
only those with notes. An opened file shows its hunks, each line with its
old and new numbers, added and removed lines in the success and error
tints.

## 3. Notes

A "+" on a line (it shows on hover) opens a small editor: several lines,
⌘/Ctrl+↩ saves, Esc puts it away. A note on an added or unchanged line is
on the **new** side (the changed file's line number); on a removed line, on
the **old** side (the original file's number). A note can be edited,
deleted, and marked 「已解决」, which folds it to one line.

Notes are this viewer's draft: kept in this computer's `localStorage`
(`aide.diffnotes.v1.<session id>`), not on the machine and not on other
devices. Without storage they last as long as the page.

Each note keeps its file, side, line number and **the line's text**. Each
time the diff is read again, a note finds its line: the line on its side
with that text at its number, or else the one with that text nearest its
number. If no line on its side has that text any more (the agent changed or
removed it, or the file has no changes left), the note is 「已过期」: kept,
listed at the top under 「已过期的批注」 with where it was and the line it was
on, never dropped. If the line comes back, so does the note. With a
truncated diff, a note on a file not loaded yet (or on the last file
loaded, which may be cut short) is left as it was.

## 4. Sending

「发给 agent（N）」, N the open (unresolved) notes, sends one message through
the same queue as the message box under the conversation
(`desktopOutbox().enqueue`), so it is delivered, retried and shown the same
way. It says what it is, then each open note in file and line order:

```
我在你的改动上留了 2 条逐行批注，请逐条处理（「新」是改后文件的行号，「旧」是被删掉的行在原文件里的行号）：

- src/app.js:2（新）
  > const b = 2;
  改成从配置读取
- README.md:3（新）
  > 更多说明
  写具体一点：
  说明怎么启动
```

A stale note goes too, marked as no longer in the latest changes. The
message is in the app's language.

As with the message box: only a session the owner started takes the
owner's messages, and an archived one takes none; the button is then off
and the view says why. While a turn runs the notes are sent all the same,
and join the turn or run next, as a message would.

The notes stay after sending, open, so the owner can check the agent's
revision against them and resolve them one by one.
