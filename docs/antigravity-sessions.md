# The Antigravity app's conversations in Aide

The owner sees in Aide the conversations the Antigravity app keeps on each
of their machines: on Antigravity's bot page, under "它自己的会话", listed
by their title in the app and opened read only (工单 #184). They are the
app's, not Aide's: Aide's own sessions with Antigravity go through its ACP
server, which keeps its conversations elsewhere
(`~/.gemini/antigravity-acp`, §5), so the two never overlap, and a conversation
of the app's can't go on in Aide (the page says so: go on with it in the
app).

## 1. Where they are read from

All under the app's folder, `$GEMINI_HOME/antigravity`, else
`~/.gemini/antigravity` (`rust/crates/aide-agy/src/agyapp`). A conversation is named by a
UUID; nothing else in these folders is taken for one, and an id given to
read is never a path.

- **`conversations/<id>.db`**: SQLite, written by the app in WAL mode.
  - Its steps are in the table that has `step_type` and `step_payload`
    columns, in `idx` order (rowid if none). The payload is protobuf with
    no published schema: the owner's messages are step type 14 (field 19,
    the text in its field 2, else 1), the replies step type 15 (field 20,
    the text in its field 1, else 8); a step's time is field 5's field 1,
    a `Timestamp`. Other steps are not shown.
  - The folder the conversation works in is the `file://` URI in
    `trajectory_metadata_blob` (`id = 'main'`): its field 7, else field 1's
    field 1 or 2.
  - It is opened read-only: `mode=ro` while the app has it open (its
    `-wal` is there; reading goes through it), `immutable=1` when not (so
    that reading makes no `-wal`/`-shm` files in the app's folder).
- **`annotations/<id>.pbtxt`**: protobuf text; its `title: "…"` is the
  title. Without one, the first line of the owner's first message.
- **`brain/<id>/.system_generated/logs/transcript_full.jsonl`** (or
  `transcript.jsonl`): a plain JSON log of the steps, read when the
  database can't be: `USER_INPUT` from `USER_EXPLICIT` (the
  `<USER_REQUEST>` parts, when the app wrapped them) and `PLANNER_RESPONSE`;
  the folder is the first `file://` URI in its first 50 lines.
- **`conversations/<id>.pb`**: an older version's conversation,
  encrypted. Listed, never decrypted.

The field numbers were read off the app's files; the MIT-licensed
[antigravity-session-export](https://github.com/deveduar/antigravity-session-export)
reads them the same way. Since the app may change them, a conversation is
read from its database first, its plain log next, and one neither can be
read from is still listed (`source` empty, `error` saying why), its
content not shown: never shown garbled.

Last activity is its last message's time (the files' modification time
only when its messages carry none). What was read is kept while none of
its files change (the page lists them every 15 s).

Nothing in the app's folders is written. None of the app's credentials are
read, and its language server (which needs them) is never called.

## 2. The API

- `MachineAdminService.ListAntigravitySessions` /
  `ReadAntigravitySession` (owner only): the conversations, and the app's
  folder read ("" when the machine has none); one conversation and a page
  of its messages (as `ReadClaudeSession` pages).
- `LocalService.ListAntigravitySessions` gathers them over the machines;
  a machine that can't be reached is listed as unreachable, its
  conversations not kept meanwhile. `ReadAntigravitySession` reads one.

## 3. The desktop app

On Antigravity's bot page, "全部对话 › 它自己的会话": by last activity
(title, how many messages, when, the folder), or that this version's format
can't be read yet; opened, the conversation read only, over it one line of
its ledger (cache hits and reference cost, 细账… opening the whole card), and
at its foot why it can't go on in Aide and the way to go on (§4). With none,
the page says so, and when the machine has no app data, that too. The
Android app does not show them yet.

## 4. Going on in Antigravity's Remote Control

Remote Control is Antigravity's own way to drive the app's conversations on
a machine from a browser (https://antigravity.google/docs/remote-control.md);
the owner turns it on in the app (Settings › Application › Enable Remote
Control). A conversation's page here has "在 Antigravity 远程控制里打开" at
its foot (工单 #186), and how that works behind 怎么用…. Aide only opens the
browser: it sends nothing through Remote Control and reads nothing of it.

- A link straight into a conversation is
  `https://antigravity.google.com/r/<instance>?p=c%2F<conversation id>`. The
  instance names the machine in Remote Control, which the app keeps to
  itself, so Aide does not know it at first: the button opens the dashboard
  (`https://antigravity.google.com`), where the owner picks the machine, and
  asks for the address the browser then shows. Pasted, its instance is
  remembered for that machine (on this computer, apps/desktop
  `agyRemote.ts`), and the button goes straight into the conversation from
  then on; "换一台" forgets it.
- Only an `https://antigravity.google.com/r/<instance>` address (or the
  instance alone) is taken.
- That the app's conversation id here is the one in that link is as the CLI's
  own Remote Control link shows it (`?p=c%2F<conversation-id>`); not yet seen
  on the owner's machine.


## 5. Aide's own Antigravity sessions are not in the app (工单 #247)

A session Aide runs with Antigravity does not show in the app's list of
conversations, unlike a Claude Code session in the Claude desktop app. It
is kept, but where the app neither looks nor lists from; nothing Aide can
do from outside makes the app list it.

- **Kept apart, by Google's design.** Aide runs Google's ACP server
  (`antigravity-acp` 1.5.2 in the ACP registry, proprietary). Its
  `paths.py` puts everything under `<GEMINI_HOME>/antigravity-acp/`: a
  session's steps in `conversations/<id>.db` (a `steps` table, as
  in the app's), its folder in `conversations/<id>.meta` (JSON), the harness's
  files in `brain/<id>`; and, it says, deliberately "not the SDK default
  `~/.gemini/antigravity`, which belongs to Antigravity Desktop" (each
  surface has its own: `antigravity/`, `antigravity-cli/`,
  `antigravity-acp/`). No flag moves the conversations alone:
  `GEMINI_HOME` moves the whole tree, sign-in included, and under it the
  folder is still `antigravity-acp/`. With a second account (工单 #191)
  `GEMINI_HOME` is that account's folder under Aide's data.
- **The app lists only what its own language server gives it.** Its list
  is kept in its `state.vscdb` (`antigravityUnifiedStateSync.trajectorySummaries`),
  filled as the language server pushes each conversation; it is not
  rebuilt by scanning a folder (Google's forum, "Conversations in
  Remote-SSH workspace are never added to history", 2026-10). Even Google's
  own CLI's conversations, whose summaries reach the app's
  `conversation_summaries.db` marked `CORTEX_TRAJECTORY_SOURCE_CLI`, are
  set aside from the list, which takes only its own sources (forum,
  "CLI (agy) conversations invisible in GUI sidebar", 2026-10;
  google-antigravity/antigravity-cli#2165, 2026-12, closed as for the app's
  forum).
- **Claude Code is not the same case.** Aide runs Claude Code itself (not
  over ACP), whose transcripts are where the desktop app's Claude Code
  keeps its own, and Aide adds the app's record of each session (§4 of
  `claude-sessions.md`); the app's index is a file per session.
  Antigravity's is one database the running app rewrites.

So Aide writes nothing into the app's folders (as in §1): copying a
session's `.db` there, or adding to the app's summaries, would be writing
the app's private databases while it runs, which it overwrites, and would
leave two copies of one conversation to go on in. Aide's Antigravity
sessions are in Aide; the app's own are here read only (§1–§3).
