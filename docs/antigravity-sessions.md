# The Antigravity app's conversations in Aide

The owner sees in Aide the conversations the Antigravity app keeps on each
of their machines: on Antigravity's bot page, under "它自己的会话", listed
by their title in the app and opened read only (工单 #184). They are the
app's, not Aide's: Aide's own sessions with Antigravity go through its ACP
server, which keeps its conversations elsewhere
(`~/.gemini/antigravity-acp`), so the two never overlap, and a conversation
of the app's can't go on in Aide (the page says so: go on with it in the
app).

## 1. Where they are read from

All under the app's folder, `$GEMINI_HOME/antigravity`, else
`~/.gemini/antigravity` (`internal/agyapp`). A conversation is named by a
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
can't be read yet; opened, the conversation read only, with why it can't go
on in Aide. With none, the page says so, and when the machine has no app
data, that too. The Android app does not show them yet.

## 4. Going on in Antigravity's Remote Control

Remote Control is Antigravity's own way to drive the app's conversations on
a machine from a browser (https://antigravity.google/docs/remote-control.md);
the owner turns it on in the app (Settings › Application › Enable Remote
Control). A conversation's page here has "在 Antigravity 远程控制里打开"
(工单 #186). Aide only opens the browser: it sends nothing through Remote
Control and reads nothing of it.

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

