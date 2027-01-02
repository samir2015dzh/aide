# Session states: what a session does, and how fresh that is

Every surface (the desktop app, the Android app, the CLI) says two things of
a session, and never folds them into one colored dot:

1. **its state**: what it is doing (§2), as its machine last said;
2. **its link**: how fresh that is (§3): its machine answers, or the turn is
   quiet, or the machine has not been heard from and what is shown is last
   known.

The reason is one failure, seen on another system: a connector dropped, the
session it ran stayed "running" for good, and the dispatcher, reading only
that, took a finished turn for a hung one. Here a session whose machine is
gone is never shown as running: it reads **lost · last known running · 7 min
ago**, and the CLI says the same in fields a program reads (§6).

One table works both out, in three languages checked against the same cases:
[sessionstate.rs](../rust/crates/aide-cli/src/sessionstate.rs) (the CLI,
and the core), [packages/core states.ts](../packages/core/src/states.ts) (the
desktop app), and the Android app's
[States.kt](../apps/android/app/src/main/java/io/aide/android/model/States.kt);
the cases are the `cases.json` that
[states.test.ts](../packages/core/src/states.test.ts) reads.
The enums are `SessionState` and `SessionLink` in
[session.proto](../proto/aide/session/v1/session.proto). Machines never send
them: whoever shows a session works them out, because the link depends on
what the viewer can reach, and on its clock.

## 1. Inputs

| From | What |
|---|---|
| the machine | `Session.status`, `progress.last_failure`, `progress.last_event_at` (when its last event was recorded; new, set with each event), `updated_at` (stands in for `last_event_at` from older machines), `progress.turn_count` and `seen.turns` (§7) |
| the relay | whether the machine is online, and `last_seen`: while it is offline, **when it last heard from it** (it used to say when it noticed it was gone, `peerQuiet` = 20 s later) |
| the owner's device (aided's replica) | `Machine.unreachable` / `syncing` (as before), and new: `heard_at`, `unreachable_since`, `lost_spans` (§4); `GetStatusResponse.state_limits` |
| the CLI | what it just read (the machine answered: that is a heartbeat), the relay's `last_seen`, and the sessions it last read of each machine (§6) |

## 2. State

| State | From | zh-CN | en |
|---|---|---|---|
| `queued` | QUEUED, PREPARING | 排队中 | Queued |
| `running` | RUNNING | 运行中 | Running |
| `waiting_input` | WAITING_INPUT | 等你回答 | Waiting for you |
| `waiting_approval` | (none yet: coding sessions ask no approvals; reserved for Her's cards) | 等你审批 | Waiting for approval |
| `done_unseen` | IDLE, no failure, a finished turn the owner has not opened (`Session.seen`, §7) | 已完成未看 | Done, not opened |
| `done` | IDLE, no failure | 已完成 | Done |
| `failed` | CRASHED; IDLE whose last turn failed | 出错 | Failed |
| `interrupted` | IDLE whose last turn was stopped on purpose | 已中断 | Interrupted |
| `archived` | ARCHIVED | 已归档 | Archived |

How a session moves between them is the machine's (docs/reliability-plan.md):
a message queues a turn (`queued` → `running`); a question pauses it
(`waiting_input`) until answered; the turn ends `done`, `failed` or
`interrupted`; the next message starts another; archiving is the only way out.
`done` and `done_unseen` differ only in whether the owner opened it.

## 3. Link

| Link | When | Shown (zh-CN) | Shown (en) | May be acted on |
|---|---|---|---|---|
| `live` | the machine answers | 运行中 | Running | yes |
| `stalled` | live, `running`, no event for the **stall limit** | 运行中 · 12 分钟无新事件 | Running · quiet 12 min | yes |
| `checking` | not heard from (or not readable) for less than the **lost limit** | 运行中？· 机器未应答 | Running? · machine not answering | no |
| `lost` | not heard from for the lost limit or longer; or its machine is not listed | 失联 · 最后已知 运行中 · 7 分钟前 | Lost · last known Running · 7 min ago | no |
| `syncing` | back, being read again, heard from now | 运行中 · 正在同步 | Running · catching up | no |

**Heartbeat.** A machine is heard from while the relay holds its connection
(the relay closes one silent for 20 s) and this device follows it without
error. While it is, `heard_at` is unset; once it is not, `heard_at` says when
it last was: the relay's `last_seen` when the relay says it is offline (the
true last byte), else this device's last look (every 2 s). So a machine that
dies silently reads `checking` from about 20 s (when the relay notices) and
`lost` at 30 s after its last byte; one that stops cleanly, at once and at
30 s. This device losing the relay itself stops every heartbeat the same
way: its sessions go `lost` too, though nothing says their machines are
offline.

**Limits.** Set on each device, the CLI included:

| | Default | Variable | Why |
|---|---|---|---|
| lost | 30 s | `AIDE_LOST_AFTER` | the relay's 20 s plus a reconnect's few: a blip never reads lost |
| stall | 5 min | `AIDE_STALL_AFTER` | past a model's longest usual think; the machine's own watchdog stops a quiet turn at 15 min |

A value is a duration (`90s`, `10m`) or seconds (`90`). The core sends its
limits to its screens (`GetStatusResponse.state_limits`).

**Recovery.** Once the machine answers again its sessions are read again
(state-sync §4.3): each shows what it really is (the turn done meanwhile, or
`failed` if aided restarted), its link `live`, by itself.

## 4. Lost spans

The owner's device keeps, per machine, the times it was lost (not heard from
for the lost limit or longer): from its last heartbeat to when it was heard
from again, a day's worth, at most 20, across restarts (`owner.db`,
`lost_spans`). `Machine.lost_spans` carries them; a session's page shows the
last one during the session: **曾失联 14:02–14:20 / Out of touch 14:02–14:20**
(**失联自 14:02** while it lasts). An outage that ends between two looks,
past the limit, is kept all the same.

## 5. Where it shows

- **Desktop**: a row whose machine is not live shows the line (a dashed grey
  ring before it) in place of its mark; a stalled row shows "quiet 12 min"
  before its clock; a session's header shows the line, "quiet …" when
  stalled, and the last lost span. Sessions not live are neither in
  progress nor waiting, and cannot be answered, interrupted or archived
  (`withKnownState`, as before, now also once a machine is not heard from).
- **Android**: the same line in the row's status, the session page's
  header, and its bottom bar.
- **Notifications** are unchanged: they never fire for a session not live.

## 6. The CLI

Every session object (`session get`, `list`, `start`, `wait` …) has, besides
`status` (the machine's, unchanged):

| Field | |
|---|---|
| `state` | §2's names |
| `link` | §3's names |
| `state_text` | the line, in English: `running · quiet 12m`, `lost · last known running · 7m ago` |
| `stale` | what is shown is last known (`checking`, `lost`, `syncing`) |
| `machine_online` | the machine answered this command |
| `read_at` | when this client read it from its machine |
| `heartbeat_at`, `heartbeat_age_seconds` | when its machine was last heard from: now, for one just read |
| `last_event_at`, `last_event_age_seconds` | its last event (null when not known) |
| `stalled_seconds` | how long a stalled turn has been quiet (0 otherwise) |

The CLI keeps the sessions it last read of each machine
(`$AIDE_HOME/sessions-seen.json`, the newest 100 per machine). While a
machine cannot be read:

- `session list` lists them under **`lost_sessions`**, never under
  `sessions`: a program that reads only `sessions` and `status` sees no
  running session of a machine that is gone; the text output lists them
  under "LOST".
- `session get` still fails as `unreachable` (exit code 4), and its JSON
  carries the session as last read, `link` `checking` or `lost`.

For a dispatcher: `link` tells whether to believe `state`. `live` and
`stalled` are the machine's word now; `stalled` with a large
`stalled_seconds` is the one to look into (`session events --after`); never
act on a `lost` session's `state` without reading it again once its machine is
back.

## 7. What the owner has seen, and questions to phones

Each session's machine keeps what the owner has seen of it (`Session.seen`,
stored with the session; sessions from before count as seen up to their
turns then). A device of the owner says so with `MarkSessionSeen` (the
local API forwards it to the session's machine), and every device reads it
back from the machine, so all of them agree:

- **Opened** (`opened`): the session's page is in front of the owner (the
  desktop window focused; the Android app in front). Its finished turns are
  seen (`seen.turns` = `progress.turn_count`), and its pending question too,
  the owner being there. A page sends it only when something is new to the
  owner (`openedNews`): nothing new writes nothing.
- **Told of a question** (`question_id`, `present`): the desktop app's main
  process, once it has notified the owner of a session's question, tells its
  machine so, and whether the owner is at the desktop: the system has had
  input within the last minute and is not locked (Electron's
  `powerMonitor.getSystemIdleState(60)` is `active`); and again once the owner
  comes back while it waits (looked at every 10 s). With question notices off
  the desktop tells nothing.
- **Reported by the owner's personal agent** (工单 #285): a turn a personal
  agent asked for (Muse through the MCP gateway, the CLI under a personal
  agent's name) ends with a receipt to it (docs/agent-messages.md, "A turn's
  receipt"). Once that agent acknowledges it as handled (`message_ack`,
  `message ack`: it read the result and told the owner), the machine counts
  that turn as seen (`seen.turns` = the receipt's turn) and shows the
  receipt as `handled` (「已读并汇报」). (A DSH session such an agent
  dispatched is also archived some minutes later: docs/dsh-takeover.md
  §7.5.) The machine asks the post office
  what became of each such receipt every 10 s for 10 minutes after the turn,
  every minute until an hour, then every 5 minutes, for at most 72 hours
  (and again after a restart). Only that: a receipt taken but not
  acknowledged, or held for the owner (`held`), refused or expired; a coding
  agent's or another client's acknowledgement; a receipt only to the
  session's creator; a failed or stopped turn (it is in needs you, never
  new); and a session the owner started (no receipt) all leave it new until
  the owner opens it. A later turn is new again until its own receipt is
  handled or it is opened.

Devices keep the later of two states of a session (by last event, then by
`updated_at`); what the owner has seen of the same turns is kept from
either (`seen.turns` is never lowered by a state that compares earlier),
for a change to what was seen is no event and leaves `updated_at` as it
was. The machine shows `updated_at` (and `created_at`) in whole seconds,
as its store keeps it, and on starting catches each session's last event
up to its stored events, so that a session read back after a restart is
never earlier than what a device held before it. Before 工单 #285 it was
(finer `updated_at`, an event after the last stored row), the devices kept
the state they held and dropped the opened one: a result stayed new
however often it was opened, until the app restarted.

**Lists** (desktop and Android) group by state: needs you (a question),
unfinished (a turn that broke off, below), new results (`done_unseen`: until opened on any
device, or reported by the personal agent that asked for it, never by
itself; kept while its machine is lost), in progress, the
rest. Lists page as before: an unopened result older than the pages loaded
shows once they reach it. A turn started on a session
with an unopened result is in progress again.

**Unfinished** (「未完成」, 工单 #306; the desktop's Overview, Android's Home):
every session whose last turn broke off, in one list, the newest first, with
why and 继续. It is no state of its own: `packages/core` works it out from
what the machine says already (`interruptions.ts`; Android's twin
`model/Interruptions.kt`; both checked against
the same `interruptions.json`, and so is the machine's first page of a list):

- listed: `failed` or `interrupted` (§2), why from `last_failure.kind`
  (stopped by hand, process exited, quota, network, failed; one an app does
  not know says that the reason is not known); and `done` or `done_unseen`
  whose work is not done (`Session.unfinished`, 工单 #277: the reasons an app
  shows). Not one that another session took over (a rescue).
- A failure is listed and counted here, not under needs you: the overview's
  tile, the sidebar's mark and Android's Home badge count only what needs you
  lists (所有者 2026-12-22). Its notification goes out as before.
- 归档全部已完成 takes none of these, until it is put away (所有者 2026-12-22).
- **继续** sends a fixed message in the same session (`SendMessage`), with a
  client message id made of the session and its last event, so that pressed
  twice, or on two devices, it runs once. It is not kept to be sent later:
  with the machine offline it fails there and then, and the session stays.
- One the machine resumes by itself (`quota_resume_at`) says when, with no
  继续; one an agent started is that agent's to go on with.
- **忽略** (`SetInterruptionDismissed`): the machine keeps it with the session
  (`Session.interruption_dismissed`), so every device agrees, and drops it as
  the next turn starts: a new interruption shows again. A failure put away is
  not in needs you either. An older machine does not know the call: the app
  says that Aide there needs updating.

**Put off** (「稍后再看」, `SetSessionLater`; the desktop's session menus and
Overview, the Android app's session menus and Home): the owner puts a
session off until a time (`Session.later`: `until`, `due`). Its machine
keeps it with the session, so every device agrees, and it is not activity
(`updated_at` stays). Only the owner may; an archived session, or a time not
to come, is refused. An older machine does not know the call: the app says
that Aide there needs updating.

- Put off, it needs the owner for nothing: it is in neither needs you nor
  unfinished nor new results, counts in no mark or badge, and its turn
  ending or failing is told neither by the desktop nor by the machine's push
  to phones. The overview lists it in a folded group of its own,
  「稍后再看 · N」, each with when it comes back; at work it is in progress
  too. 归档全部已完成 and 全部标为已读 pass it by.
- At its time the machine sets `due` and pushes it: no device needs a clock
  of its own. The session is in needs you (「到点了，该看了」) until the owner
  opens it, and the desktop and the Android app notify once. The machine has
  one timer, for the next one due; it looks at the clock again at least once
  a minute, as timers stand still while a computer sleeps. A time that passed
  while aided was off is due as it starts.
- It is taken back (`later` unset) when the agent asks a question; when the
  session works again after being at rest; once due, when the owner opens it
  (`MarkSessionSeen`, `opened`) or answers its question; when it is
  archived; or by the owner (「现在就看」, `SetSessionLater` without
  `until`). A turn that only ends leaves it put off.

**Questions to phones.** The desktop notifies at once, as before. A phone is
told (the machine's sealed push, `holdQuestion`; the Android app's own,
`LiveNotices.questionDue`):

| The machine's record | The phone |
|---|---|
| no desktop told of it within 10 s of its asking (none runs) | at 10 s |
| a desktop told of it, the owner away | at 3 min, if still unanswered |
| the owner at a desktop while it waited, or opened it | never |
| answered | never (and an earlier notice withdrawn) |
| an older machine (keeps nothing seen) | at once, as before |

Failures, new sessions and Her's notices are unchanged: at once everywhere.

## 8. Compared with Agents Anywhere

What AA's DSH connector does (its npm package `@agents-anywhere/dsh-bridge-next`
2.1.0, read only): a heartbeat every 20 s, a reconnect every 3 s, and, on
connect, a sync of every existing session; each session carries
`lastActivityAt` (its last event's time) and the items of its timeline
`running` / `done` / `failed` / `interrupted`. Its lists show a status dot and
the last activity time.

| Situation | AA | Here | Why |
|---|---|---|---|
| running | dot + last activity | `running`, with the turn's clock | same |
| idle | dot + last activity | `done` / `failed` / `interrupted`, with when it changed | finer: why it stopped |
| quiet for long | the same running dot | `running · quiet 12 min` (stall limit) | the dispatcher's main question: really at work? |
| connector / machine gone | the last reported state stays (the 2026-11-08 failure: "running" for good) | `checking`, then at 30 s `lost · last known running · N min ago`, never "running"; the CLI the same, in fields | the work order's rule |
| just back | sync of existing sessions, states realign | read again (`syncing`), states realign by themselves; the lost span kept | same, plus the trace |
