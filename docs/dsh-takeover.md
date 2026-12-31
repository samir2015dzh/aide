# Taking over a DSH session

The owner can take over one of DeepSeek Harness's own sessions (opened in
DSH Desktop, or by another tool) from Aide: send it messages and stop
its turn, from the desktop app or the phone. Work order: the handover
repository's "接管 DSH 原生会话并发送消息" (the owner's ruling: A2, the way
Agents Anywhere does it). Inventory and measurements: `DSH-TAKEOVER.md` and
`TAKEOVER-MEASURE.md` there.

## 1. Why a plugin

A DSH session is owned by one DSH Host at a time: one process writes it,
holding the session's write lock (a `flock` on `session.lock`, or on
Windows a named semaphore), from when it opens the session until it closes
it. DSH Desktop holds every session it has open. A second writer can't
have it: DSH's ACP server (`dsh --profile acp`, which Aide's own DSH
sessions run in) can't resume a session another process holds, and takes
one prompt at a time, with no queue.

So Aide doesn't write a DSH session itself. A plugin in DSH Desktop's
profile (`apps/dsh-bridge`, `@aide/dsh-bridge`) calls DSH's own session
controller in-process, as DSH's window does: the Host that owns the
session writes it, and a message sent while a turn runs is queued for the
next turn (`mode: 'queue'`) or goes into that turn (`mode: 'steer'`, plugin
0.10.0), as one typed in DSH would (§7.7).

## 2. The bridge

- **Endpoint**: a Unix socket in `<DSH home>/aide-bridge/` (0700), or on
  Windows a named pipe with a random name. `bridge.json` there (0600) holds
  the endpoint and a random token; every request carries the token.
- **Protocol** (one JSON object per line, version 1): `hello` (version,
  which DSH services the Host has, and `features` beyond the first
  plugin: `options`, `selections`, `from`, `outbox`, `attach`, `archive`, `discard`, `images`, `queue`, `native`), `state {sessionId}` (whether the
  session's Agent runs in this Host), `prompt {sessionId, requestId,
  text, model?: {provider, model, effort?}, permission?, images?: [{path,
  mediaType}], mode?: "queue" | "steer"}`, `options {sessionId}`, `queue
  {sessionId}` and `queueChange {sessionId, itemId, action: "edit" | "send" |
  "remove", text?}` (plugin 0.10.0, §7.7), `cancel {sessionId}`, `outbox {waitMs}`, `outboxDone
  {id, ok, …}`, `attach {sessionId, title?}` (plugin 0.4.0: a session a
  DSH process of Aide's own wrote, in DSH Desktop's sidebar, §7.2), `archive {sessionId, archived}`
  (plugin 0.5.0: archived in Aide, archived there, §7.3), `discard
  {sessionId}` (plugin 0.9.0: a session that never got a message, deleted,
  §7.5), `acp`
  (plugin 0.7.0: from here the connection speaks ACP, for one session the
  Host runs, §2.4).
- **Agents both ways** (plugin 0.3.0, features `from` and `outbox`;
  docs/agent-messages.md §15.3): `prompt` may carry `from: {address,
  name}` and `messageId`, which the plugin puts before the text for the
  session's model; the plugin registers the tool `aide_message_send` in
  the Host's tool registry (`ctx.get('tools').register`, a
  `ToolDefinition` written out: JSON Schema parameters and output, so the
  plugin needs nothing of DSH's at run time), and keeps what sessions send
  for aided: `outbox {waitMs}` hands them out (once each, waiting up to 25
  s), `outboxDone {id, ok, messageId?, to?, error?}` answers the tool,
  which otherwise fails after 30 s ("is Aide running?"). The plugin never
  sends anything itself: aided decides who a send may go to, and sends it.
- **Model and permissions** (plugin 0.2.0), as DSH's own pickers and
  Agents Anywhere's bridge set them: `options` lists DSH's models
  (`llm.listProviders`, `listModels`, each model's reasoning efforts from
  `resolveModelInfo`; a provider DSH can't list now is left out) and
  permission presets (`permissionPresets.catalog()`, not `custom`), and
  for a session DSH Desktop has open, its own (`sessionProjections`
  `modelSelection`, `permissionPresets.current`). A prompt that names
  them opens the session (`sessionController.resolveAgent`), checks the
  model (`llm.resolveCallConfig`), and sets what differs:
  `sessionController.selectModel`, and the session's `/permission
  <preset>` command; then queues the message. A selection DSH refuses
  stops the message (nothing is sent). aided sends selections only to a
  plugin that lists `selections`; an older one is told to be updated.
- **Files** (plugin 0.8.0, feature `images`; 工单 #315): aided saves a
  message's files on the computer and lists them by path after its words, as
  for Aide's own sessions; `prompt`'s `images` names the pictures among them,
  which the plugin reads from there (absolute path, PNG, JPEG, GIF or WebP,
  at most 3.5 MiB, at most 20) and gives DSH as image parts after the text.
  One it can't read stops the message. A model that takes no pictures: DSH
  refuses the message, and its words are shown.
- **Request ids** start `aide-`. DSH keeps the id as the message's
  `rpcId` and drops a second message with the same one, so a retry can't
  send twice; and Aide reads a message with such an `rpcId` as sent from
  Aide: by the agent the machine recorded for that id (below), else by the
  owner.
- **No silent waits**: the plugin gives DSH 20 seconds to accept a message
  and then answers `timeout` (DSH's own web page was measured to hang
  silently on a held lock); aided gives each call a deadline.

### 2.4 ACP over the bridge (plugin 0.7.0, feature `native`)

After `acp` is answered, the connection carries ACP (JSON-RPC 2.0, one
message per line) with the Host as the agent, for one session:
`initialize`, `session/new`, `session/resume`, `session/set_config_option`
(`model`, `reasoning_effort`, `mode`), `session/prompt`, `session/cancel`,
`session/close`; it sends `session/update`, `session/request_permission`
and `elicitation/create`. Values and updates are as DSH's own ACP bridge
has them. Beyond ACP:

- `session/new` takes `_meta.aide {title, workspaceTitle, sessionId}`: the
  session's title, the name of the workspace made for its folder when there
  is none, and (plugin 0.9.0) the id DSH makes it under, which aided chose
  and noted first (§7.5).
- `_aide/steer {sessionId, prompt}`: a message into the turn under way;
  refused when none is.
- `_aide/set_title {sessionId, title}`.
- The notification `_aide/turn {state: "started", by}`, then `{state:
  "ended", stopReason | error}`: a turn Aide did not ask for.
- A turn the Host ended by stopping itself is an error, not `cancelled`
  (plugin 0.10.1; §7.8).

Closing the connection stops a turn Aide asked for and takes Aide's tools
away; the session stays the Host's.

## 3. aided

`MachineAdminService` (owner only; `LocalService` passes them through):

- `SetDSHTakeover`: Aide's own per-session switch, kept in the
  machine's store, off for every session until the owner turns it on.
  `DSHSession.takeover` shows it.
- `SendDSHMessage`: the session must be one of DSH's own (not one Aide
  started) and taken over. aided dials the bridge (3 s), asks whether
  DSH Desktop runs the session's Agent, and, if not but another DSH process
  holds its lock, refuses before DSH is asked ("another DSH program has
  this session open"). Then it hands the message over (25 s). Refusals are
  FAILED_PRECONDITION, DEADLINE_EXCEEDED, NOT_FOUND or INVALID_ARGUMENT,
  each with what to do; nothing is left pending. `attachments` (at most 20,
  32 MiB together; the text may then be empty) are kept in aided's data
  folder, `dsh-attachments/<session>/<request id>/`, so a retry is the same
  message; removed when DSH refuses the message, and 7 days after the last
  one once DSH has the session no more. A plugin without `images` gets
  nothing, not even the words: FAILED_PRECONDITION, reason
  `dsh_attachments_unsupported`. `DSHBridge.attachments` says beforehand
  whether files can go; the apps go by it, because an older aided would drop
  the field without a word, and say what to update: the plugin, or Aide there.
  Read back, the list is the message's attachments, not its words.
- `InterruptDSHSession`: the live Agent's `cancel({kind: 'user'}, {keepInbox:
  true})`: the turn stops, what waits stays, as with DSH's own stop. (Before
  plugin 0.10.0 the queue was cleared with it.)
- `DSHSessionQueue`, `UpdateDSHQueue`, `SendDSHMessage`'s `steer` (§7.7):
  only where `DSHBridge.queue`; an older plugin answers FAILED_PRECONDITION,
  reason `dsh_queue_unsupported`, and a message to steer waits instead
  (`steered` false).
- `DSHSessionOptions`: the plugin's `options`. `SendDSHMessage` takes
  `model` (`DSHModel`) and `permission`.

For an agent (`MachineService`, the owner's ruling of 2026-11-20: the
dispatcher may write, only where the owner opened the door):

- `SendDSHMessage` and `DSHSessionOptions`: only a DSH session the agent
  may read (as `ReadDSHSession`: its grant sees sessions it did not start,
  in the session's folder) **and** the owner took over; otherwise
  NOT_FOUND, or FAILED_PRECONDITION "the owner has not taken over this DSH
  session". Turning takeover on, stopping a turn and preparing the plugin
  stay the owner's.
- The machine records each agent's message (`dsh-sent/<request id>`: its
  client id and name) before it goes; reading the session, that message is
  the agent's (`UserMessage.from`, `from_name`), shown "Muse 经 Aide 发送".
  Another sender can't reuse the id. The audit log names the sender.
- The CLI: `aide message send --to dsh_… --message … [--model
  provider/model[/effort]] [--permission <preset>]`; `aide session get
  dsh_…` shows `takeover` and, taken over, the choices.
- `ListDSHSessions` gives the owner the bridge's state: not installed, not
  running (and why, where it is installed: §4, "Not answering"), running,
  incompatible.

The audit log records each switch, send (the message's hash) and stop.

## 4. Installing

DSH reserves the `desktop` profile for DSH Desktop: the npm `dsh` refuses
to manage its plugins. Installing is DSH's job, through DSH Desktop's
plugin manager, which checks the plugin against the running DSH
(`engines.dsh`), restores the profile when an install fails, keeps a plugin
that won't load from taking the Host down, and turns it off or removes it.
aided never writes into the profile.

**Handed to DSH (工单 #59).** The owner presses 让 DSH 装好它 (Connect ›
DSH, the DSH page, or a bot's workbench on the phone) once. aided
(`InstallDSHBridge`) prepares, as below, then starts a DSH session in
`<DSH home>/aide-bridge` (the project `aide-dsh-bridge`, worked in place)
whose task (`dshnative.InstallPrompt`) is: install the package with DSH's
plugin manager; when it fails, read the operation's `pnpm.log` rather than
DSH's message, and find what really stops it; check the profile for
packages an earlier failure left half removed and repair them; restart DSH
Desktop; check with `aided dsh-bridge status`; and report with
`aided dsh-bridge report --ok` or `--failed --reason "<why, for the owner>"`.
One already under way is not started twice.

What it was written from: on a Windows machine DSH Desktop said "没有写入权限"
(no write permission), but the folder's ACL was fine. The operation's
`pnpm.log` had `EPERM … rename <pkg>_tmp_… -> <pkg>` for a package whose
executable another plugin's resident connector was running: Windows will
not replace a running image, and DSH sorts every EPERM as a permission
problem. The failed install had also removed most of another package (its
`package.json` gone), and the repair after it hit the same lock.

The report lands in `<DSH home>/aide-bridge/install-report.json` (the
install itself in `install.json`). aided's DSH loop (every 5 s; 30 s while there is no DSH home) checks the
agents again when a report comes and when the plugin starts answering, so
the Connect page follows without the owner asking: DSH at it (with its
task to open), failed (DSH's reason as written), installed but not answering
(why: "Not answering" below), installed. A task that ended without a report shows
as failed, saying to open it.

**By hand**, folded under 让 DSH 装好它 for when DSH can't: Aide prepares
(`aided dsh-bridge prepare`, `PrepareDSHBridge`): it backs up DSH's
configuration files (the DSH home's and each profile's `package.json`,
`cordis.patch.yml` and the like; not sessions or packages) into
`<DSH home>/aide-bridge/backups/<time>`, and writes the plugin's package
there (aided carries it: `rust/crates/aide-machine/src/dshbridgeinstall.rs`). The owner installs
that file in DSH Desktop › Plugins and restarts DSH Desktop.
`aided dsh-bridge status` says whether the plugin answers, and why not.

**The install's project (工单 #283).** The install keeps working in place
in `aide-dsh-bridge`, Aide's own project (never the default workspace: DSH
installs from the folder that holds the package and the backups). The
install card says so in words, on every surface that offers it ("这一单落在
Aide 专用的项目 aide-dsh-bridge…"). The project is in none of the owner's
lists (`ListProjects`, the watched world, `aide project list`, the config
export) nor any agent's, and a wildcard agent (TASK_VISIBILITY_ALL) does
not see sessions working under `<DSH home>/aide-bridge` either. aided
registers it when an install starts and lets it go
(`releaseBridgeProject`, audited `dsh.bridge.project`) once none of its
sessions is at work — queued, starting, running or asking the owner —
reported or not, success or failure: from the DSH loop (within about 20 s
of the install's turn ending, measured 19.5–19.9 s) and at each agents
check. Only the record goes: the folder, its package, `install.json` and
the report stay, and so does the install's session, which is not read only
for it (the apps never call that project gone): a turn the owner asks of
it after runs again in the plugin's folder, the machine registering the
project for it (still in no list) and letting it go after. The next
install registers it again. A machine upgraded with the project left from
an earlier install lets it go at its first look.

**Out of date (工单 #283).** aided compares the running plugin's version
with the one it carries (`latest_version`) as the apps do (dot by dot, each
part's leading digits, a missing part 0) and says it in
`DSHBridge.outdated`; an incompatible plugin counts as out of date too. The
first look that finds it out of date is recorded (`dsh-bridge/outdated` in
the machine's store, with the versions; audited `dsh.bridge.outdated`) and
its moment is `DSHBridge.outdated_since`, the same at every look after,
over a restart of aided, and while DSH Desktop is closed, until a look
finds the plugin running up to date; going out of date again after that
is a new moment. That moment is the owner's one reminder:

- DSH's bot reads 插件过旧 (Plugin out of date), with the versions and
  what it means, on the roster, its page and the machine's agent list; its
  page has the install right under the head.
- 需要你处理 (Needs You) has a row for it, counted in the overview's tile
  and the sidebar, whose 去安装新版 opens DSH's bot page at the install.
- The desktop posts one notification for each moment (none for one more
  than a minute older than the app's start: the row says it), the phone one
  local notification; clicking either opens DSH's bot page.
- A taken-over DSH session's page says the plugin is out of date above the
  box, with 让 DSH 装好它, instead of calling it fine.

**Not answering (工单 #307).** Installed is not running: a plugin too old
for its DSH stays silent however often DSH Desktop restarts, and "restart
DSH Desktop" then leads nowhere. aided works out why an installed plugin
does not answer and says it in `DSHBridge.offline`, the one field every page
and `aided dsh-bridge status` read, with the version in DSH Desktop's
profile in `installed_version` (`dshnative.WhyOffline`):

| `offline` | What aided sees | What the owner is told |
|---|---|---|
| `DSH_CLOSED` | No DSH Desktop process | Open it; nothing is wrong with the plugin |
| `RESTART` | The plugin's folder is newer than the running DSH Desktop | Restart DSH Desktop |
| `STARTING` | DSH Desktop started, or the plugin last answered, under 2 minutes ago | It comes online by itself |
| `SILENT` | DSH Desktop has run longer than that and the plugin is silent | 插件没上线: maybe too old (both versions); restarting does not help; 重新安装／更新插件 |
| `UNKNOWN` | Whether DSH Desktop runs can't be told | Open it if it is closed; else reinstall |

`SILENT` is also listed, and counted, under 需要你处理 on the desktop overview
and the phone’s Home, leading to DSH’s page; it never sends a notification
(所有者 2026-12-22).

The process is looked for by DSH Desktop's program name, without its helper
processes or the CLI Aide runs from it (`provider.RunningApp`). On Linux
one not found is unknown, not closed; there a plugin put in within 10
minutes is taken to wait for a restart. While an install is under way or has
failed, `offline` is unset and the install says the rest. 重新安装／更新插件 is
the install above, on DSH's page, the machine's page, the Connect page and
above the box of a taken-over session. Older apps read `install` alone, so a
silent plugin is a failed install there, which offers it again.

## 5. Apps

On a DSH session's page: 接管这个会话 in the message box's place, which asks
first what it means. Taken over, a box to write in, Send, and Stop while a
turn runs; the tag 接管中, beside the state on the desktop and under the title
on Android, ends it. In the box, one button for the model, its effort and the
permission preset the session goes on with, from the plugin's options (left as
they are unless changed). While
a turn runs, the owner chooses whether a message goes into it or waits, as in
an Aide session. What DSH has not taken yet stands below the conversation, each
message with what it waits for, and can be edited, sent now or deleted; one
just sent is shown until the log or the queue has it. A failed send says it was not sent and why, keeps the text, and
shows the plugin's state; a timeout keeps the message's id for the retry.
Messages sent from Aide read "经 Aide 发送"; an agent's, "<name> 经 Aide
发送".

Separately, every message in an Aide session now names its writer
(`UserMessage.from`, `from_name`): the owner joining a session one of
their agents started is shown as such.

## 6. The list: a machine gone, an empty list

- **A machine that can't be reached** keeps its DSH sessions in the list as
  this device last read them (`DSHSessionEntry.lost`, `read_at`; kept in the
  owner's process, not on disk), as Aide's own sessions are kept
  (docs/session-states.md): **失联 · 最后已知 在 DSH 中打开 · 3 分钟前**,
  never as what they do now, and with no switch or box to write in. Their
  conversation is read once the machine is back. The relay itself gone, every
  other machine's are lost the same way; this computer's are read as ever.
- **Which DSH home was read**: each machine says (`dsh_home`). With no
  session found, the page shows it, and that DSH Desktop keeping its data
  elsewhere is fixed by setting the user environment variable `DSH_HOME` to
  that folder (aided reads the user's environment as DSH does).
- The Agent page of DeepSeek Harness (Settings › Machines) links to the page.

## 7. Checked against DSH 0.2.2-rc.5's packages (not run)

What the plugin relies on, read from the npm packages of the version on the
owner's computer (`@deepseek-ai/dsh@0.2.2-rc.5`) and from Agents Anywhere's
bridge (`@agents-anywhere/dsh-bridge-next@2.1.0`), which calls the same:

- `sessionController.prompt({sessionId, requestId, mode: 'queue', content},
  signal)`: a cold session is resumed by it ("prompt … may resolve or resume
  an ordinary Session"); a retry with the same `requestId` is answered with
  the first acceptance; the in-process call is the owner's (a `principal`
  is recorded only for a non-owner Remote caller). AA calls it the same
  way, then `sessions.flush(agent.session)`, as the plugin does.
- `agents.get(id)?.cancel({kind: 'user'})`: as AA. Cancelling needs the
  session live, so `cancel` answers "not running here" otherwise.
- `ctx.effect(…)`: Cordis 4.1.0 (rc.5's) has it.
- `engines.dsh` `>=0.2.2-rc.1 <0.3.0-0` (since 0.4.0 of the plugin,
  `<0.4.0-0`: §7.1): DSH checks `engines.dsh` alone when a plugin declares
  it, and prereleases take part in the range, so rc.5 and a 0.2.2 release
  load it.
- Installing from a path: the plugin manager reads an absolute path's
  `package.json` (and a tarball after fetching it); DSH Desktop brings its
  own package manager for this ("application-owned profiles supply their
  bundled package-manager invocation"), where the npm `dsh plugin` needs
  pnpm on PATH.

### 7.1 DSH 0.3.0-rc.2 (工单 #279; plugin 0.4.0)

Read from DSH's source at the tag `dsh-v0.3.0-rc.2`, against rc.5 and
rc.1 (not run):

- **What stopped it**: `engines.dsh` `<0.3.0-0`. DSH's plugin
  compatibility check is unchanged (the declared range alone decides,
  prereleases included), so 0.3.0-rc.2 refused to install or activate
  plugin 0.3.0. 0.4.0 declares `>=0.2.2-rc.1 <0.4.0-0`: what it uses is in
  0.2.2 as in 0.3.0, and a 0.4 DSH is checked again before it is allowed.
- **Unchanged**: Cordis's `ctx.get` and `ctx.effect`;
  `sessionController.prompt` (queue mode, `requestId`, the in-process
  caller the owner), `resolveAgent`, `selectModel`; `agents.get` and
  `cancel({kind: 'user'})`; `sessions.flush`; `llm` (`listProviders`,
  `listModels`, `resolveModelInfo`, `resolveCallConfig`);
  `permissionPresets` (`names`, `catalog`, `current`); `commands.find`
  and `execute`; `tools.register` and the tool definition (`output`
  with `schema` and `render`); the package's `dsh` manifest
  (`cordis.patch.yml`).
- **Changed, followed**: `sessionProjections.snapshot` is deprecated for
  `getProjections` (the plugin uses `getProjections` where there is one);
  `/permission` answers a veto with `{kind: 'error', text}` instead of
  throwing (the reason is now in the plugin's refusal); a tool may run on
  an SSH exec host, and one that does not say `host` fails there
  (`aide_message_send` says `independent`: it runs in the Host). The
  session controller lost `modelCatalog`, `initializeDefaultModel`,
  `openWorkspacePath`; the plugin used none.
- **rc.1 → rc.2**: agent-loop takes the deprecated `agents` config with a
  warning again (in rc.1 a profile with it failed to start the Host, so
  the plugin did not run: the Connect page showed it not running); the
  rest (CUA built in, its signing, UI) does not touch the plugin.
- **The plugin's own endpoint keeps its own token.** 0.3.0's standard
  connection auth (`connectorAccounts`, `authorization`) is for a plugin's
  account with an outside service, signed in by a person on the Plugins
  page, with the result kept in DSH's credentials. The bridge has no such
  account: its peer is this user's aided on this computer, which needs no
  sign-in, and DSH offers no local endpoint a plugin can expose with it.
  Going through DSH's own gateway instead would put aided's requests on a
  surface reachable from the network.
- **Release notes** were not reachable from where this was built; the
  above is from the source and its commits.

### 7.2 Aide's sessions in DSH Desktop's sidebar (工单 #279)

This is for the sessions a DSH process of Aide's own wrote: those from
before plugin 0.7.0, or from before any plugin (§7.4 has the rest). Aide ran
them as `dsh --profile acp`: another DSH process, writing the session to the DSH home DSH Desktop reads. DSH Desktop's sidebar groups
sessions by workspace (`@deepseek-ai/dsh-workspace`), and groups the
history only on its very first start: a session written later is in no
workspace, and an open window learns of a session only from its own Host
(`api-session/added`) or by pulling the list again. DSH's own import of
chats into a workspace does the same as this: `attachSession`, then the
list again.

So aided, once the plugin answers and then between two outbox waits (up
to 20 s), asks the plugin (`attach
{sessionId, title?}`, feature `attach`) for each DSH session of Aide's not
placed yet (`dsh-attached/<ref>` in its store): the plugin reads the
session's header from DSH's session store (`sessionPersistence.stat`),
finds the workspace of its folder (`workspaceRegistry.resolveByPath`) or
makes one (`create`, titled `<project> · Aide` for a worktree), and puts it
there (`attachSession`, which DSH checks against the header's folder); an
open window lists it once it pulls the list again. Not those whose folder
is gone (a removed worktree: "gone"). A session DSH has not written yet
(it writes on the first message) is asked again a minute later. Not the install task's
own session, nor subagents'. aided writes nothing of DSH's for it.

What it does not do: a worktree's workspace stays in the sidebar after
the worktree is removed (DSH shows it as missing; the owner removes it
there).

### 7.3 Archived in Aide, archived in DSH Desktop (工单 #67; plugin 0.5.0)

Archived on one side is archived on the other. DSH Desktop to Aide is a
read: aided looks at `global.archivedSessionIds` in DSH's
`storages/workspace.json` every 30 s (SyncArchives). Aide to DSH Desktop
used to be a write of that file by aided, which DSH Desktop does not
expect: its workspace registry keeps the state in memory and writes it
whole on its next change, so while DSH Desktop ran, aided's write was
lost, or lost one of the owner's own (a pin, an archive) made meanwhile.

So aided writes nothing of DSH's for it now. Archiving or unarchiving a DSH
session in Aide notes it (`dsh-archive/<ref>`: `1` or `0`, the latest
winning), and once the plugin answers, then between two outbox waits,
aided asks the plugin (`archive {sessionId, archived}`, feature
`archive`) for each note. The plugin asks DSH's own registry
(`workspaceRegistry.archiveSession`, `unarchiveSession`, both in
0.2.2-rc.1 and 0.3.0-rc.2), which writes its file as when the owner
archives in DSH Desktop. Without `stopActivity`: a session at work in DSH
Desktop is refused (`WorkspaceActiveSessionError`, "busy") and asked again
a minute later, never stopped. One DSH does not know
(`WorkspaceUnknownSessionError`, "not-found": it ended before its first
message) has nothing to archive: its note goes. Done, the note goes too,
unless the owner changed it again meanwhile. A note made while DSH Desktop
is closed, or its plugin predates 0.5.0, waits for it (aided says once
that the plugin is too old; the Connect page already reminds the owner to
update it).

### 7.4 Aide's sessions are DSH Desktop's own (工单 #303; plugin 0.7.0)

With the plugin in DSH Desktop's profile, the DSH Host in DSH Desktop runs
the sessions Aide starts; no second DSH does. The window then lists a new
one, titled and at work, continues it and stops it as any of its own,
because it is: nothing is told to windows by Aide. (Plugin 0.6.0 announced
the rows of another process's sessions to open windows, again and again;
that is gone.)

- **How aided runs one**: as any ACP agent, but its process is `aided
  dsh-bridge acp --home <DSH home>`, which passes ACP between its stdio and
  the bridge (§2.4). So what Aide does with an agent's turns, approvals,
  questions, stalls and limits is the same code for both.
- **What does the work in the Host**: `workspaceRegistry` (the folder's
  workspace, found or made) and `sessionController` `create({workspaceId})`,
  `prompt` (`queue`, `steer`), `cancel`, `updateQueue`, `rename`,
  `resolveAgent`; the model and effort on the session's Agent
  (`agent.model.select` after `llm.resolveCallConfig`, not `selectModel`,
  which would also make it the owner's default for new sessions); the
  permission preset by the session's `/permission` command. Each is read
  back from DSH, and one DSH did not keep fails. Aide's tools are an MCP
  client (`@deepseek-ai/dsh-mcp-client`) in the session's own scope, while
  aided has the session.
- **What aided hears** is the Host's events: `session/event`,
  `agent/inbox/claimed`, `agent/error`, `agent/disposed`, and
  `approval/request` and `user-questions/request` of a turn Aide asked for.
  Those of a turn the owner began in a window are asked there.
- **The owner goes on with it in DSH Desktop** while aided has the session
  open: it runs in Aide too, and ends there with what it said. aided lets
  go of a session idle for 10 minutes; what the owner does in it after that
  is in DSH only, until Aide's next message in it.
- **When it can't** (the owner, 2026-12-31; #303 had the start fail): DSH
  Desktop closed, the plugin off, or one from before 0.7.0: a DSH of Aide's
  own (`dsh --profile acp`) runs the session, the same conversation in the
  same DSH home, and the session says so where it began: a status event with
  no status, reason `dsh_by_itself`. Within about 20 s of the plugin
  answering, aided lets go of the idle ones; the next message runs in DSH
  Desktop, and the session says that too (`dsh_desktop`). Just opened, DSH
  Desktop gets 10 s to have its services up. A session another DSH process
  has open is not given a second one: that start fails (`start_failed`),
  as does one where `dsh` can't be started either; it says both reasons.
- **Where `dsh --profile acp` runs anyway**: where the plugin was never
  installed; for the install's own task, which restarts DSH Desktop; and
  for a one-off turn. What DSH offers (models, presets) is also found that
  way.
- **Differs from a process of Aide's own**: the session's shells do not
  have `AIDE_SESSION`, `AIDE_PORT_BASE` and the like (DSH passes a
  session's shells `DSH_*` only); the session's model also sees the
  plugin's `aide_message_send`, which is refused for it, beside Aide's own
  tools.

Run against DSH 0.3.0-rc.4's published package (its `web` profile, which has
the same session controller; not DSH Desktop's window), a DSH home of its
own and a model on this computer: two sessions started one after the other
in two folders, in the Host's list within about a second, titled, at work,
in their workspaces; the model got the model and effort asked for; a
message mid-turn, a stop, a turn typed and stopped in the Host, an
approval, a question, Aide's tools; the Host closed and opened again.

### 7.5 Aide's sessions put away (工单 #317; plugin 0.9.0)

So that the sessions Aide makes don't pile up in DSH Desktop's list. Only
Aide's own are ever touched: a session made in DSH Desktop is neither.

**Archived once read back.** A DSH session an agent dispatched (not one the
owner started) is archived in Aide, and so in DSH Desktop (§7.3), once the
agent that asked for its last turn has read what came of it; never deleted:
it is the record of the work, listed under the archived ones and opened
from there on both sides. What tells that it was read:

- the turn's receipt acknowledged as handled (docs/agent-messages.md, "A
  turn's receipt"), by a personal agent, as for what the owner has seen
  (docs/session-states.md §7); taken, held for the owner or refused is not
  enough;
- and, when the result is longer than the receipt carries (2,000
  characters), that agent having fetched the session (`session get`), which
  returns it whole, since the turn ended.

Then 10 minutes more, as an archived session takes no messages and the
agent may go on with it. It stays while it is at work, has a message
waiting, work left or in the background, the owner pinned it or wrote a
draft in it; when its last turn failed; and, brought back from the archive,
until its next turn is read back. aided looks every 30 s, whether or not
DSH Desktop is open.

**Deleted when never used.** A start that fails after DSH made the session
(a model DSH no longer offers, DSH Desktop closed halfway) leaves an empty
one with the task's title. aided chooses the id a session is made under and
notes it (`dsh-shell/<id>`) before asking DSH for it, so such a one is known
for Aide's own even though no session of Aide's kept its id; the DSH
sessions Aide ran before are noted once. The plugin is asked to `discard`
each one noted, and refuses ("used") unless all its log holds is what
setting a session up writes (title, model, permissions): anything else in
it, a queued message or an event it does not know included, and it is kept
for good and its note goes.

Before 0.4.0 DSH has no way to delete a session, and 0.4.0's
(`workspaceRegistry.deleteSession`) closes one that is open and deletes it
whatever it holds. So the plugin does what DSH's own code would have to, and only here writes
DSH's files: it opens the session's log for writing through DSH's session
persistence, which takes DSH's own lock on it (while DSH has the session
open, or another DSH process does, that is refused: "busy"); reads it
through; removes the log, the lock and the folder, refusing if there is
anything else in it, then the session's cached projection; and has DSH's
workspace registry drop it (`detachSession`). A session stays open in the
Host that made it until that ends, with no way for a plugin to close it. So
an empty one goes within about 20 s of the plugin answering after **DSH
Desktop was next started**; until then DSH's own sidebar hides it, being
blank, unless it is the one shown.

Run against DSH 0.3.0-rc.4's published package (its `web` profile), a DSH
home of its own: one set up and never used, with Aide's tools, archived
even: refused while open, deleted after a restart, its id then unknown to
DSH and still gone after another; one with a message, and a blank one made
in DSH, listed and opened as before.

An empty session left by an Aide from before this whose id Aide never
learned can't be told from the owner's own, and stays.

### 7.6 DSH 0.4.0-rc.1 (plugin 0.9.1)

Read against 0.3.0-rc.5's packages, and run: the published package (its
`web` profile) with a home of its own and a model of the test's.

- **What stopped it**: `engines.dsh` `<0.4.0-0`: DSH 0.4.0-rc.1 refuses to
  install plugin 0.9.0 and names the range. 0.9.1 declares
  `>=0.2.2-rc.1 <0.5.0-0`; a 0.5 DSH is checked again first.
- **Its logs, in aided**: a session that gets a message now has an
  `environment/change` event (the saved environment it follows), not marked
  ignorable, and aided read nothing of a log with an event it did not know
  ("unsupported DSH log format"). It now reads past any such event: DSH's
  rule to refuse is for going on with a session, which aided leaves to DSH,
  and a change that makes a log read wrong gets a new format version, which
  is still refused. This is aided's, not the plugin's: it takes an updated
  Aide.
- **Workspaces** (registry version 3): a workspace has no `path` but a
  default environment, which lists its folders; `attach` takes the folder
  from `environments.mainDirectory`. A session may be in any one workspace,
  whatever folder it works in, and `attachSession` refuses one another has:
  one the owner moved is found (`resolveBySession`) and left where it is.
- **Unchanged**: the rest of what the plugin uses (§7.1, §7.4, §7.5): a
  session made, set up, titled, prompted, steered, cancelled, asked for
  approval, archived, brought back, and an empty one deleted after a
  restart, all as on 0.3.0-rc.5.

**The rest of 0.4.** `TestRealDSHBridge` (e2e, `AIDE_REAL_DSH=<a dsh
command>`) installs the plugin as aided packs it, runs a session of Aide's
in that DSH's Host, two turns, reads its log back and archives it. It passes
on every 0.4 release so far (alpha.1 to rc.1) and on 0.3.0-rc.5. CI's
`dsh-latest` runs it and the other `TestRealDSH*` daily on DSH's latest
release, so one that breaks something shows there; a 0.5 fails it until
`engines.dsh` is widened.

### 7.7 Into the turn, or queued (plugin 0.10.0)

The owner's report: with DSH taken over, a message sent while a turn ran
always waited, was shown nowhere, and could not be changed, sent now or taken
back. Run in the published 0.2.2-rc.5, 0.3.0-rc.5 and 0.4.0-rc.2 (their `web`
profile) by `TestRealDSHQueue`, which CI's `dsh-latest` runs daily too; not in
DSH Desktop yet (§8).

- **Sending**: `sessionController.prompt` takes `mode: 'steer'`. With no turn
  running, either mode starts one. The answer says which it was.
- **Reading**: the live Agent's inbox: what is steered into the turn, then what
  waits for its own. A session DSH Desktop does not have open has none. An
  answer holds the first 20 messages, each cut at the size of a message.
- **Changing**: `sessionController.updateQueue({sessionId, itemId, action})`,
  `edit`, `remove` or `steer`, in all three versions. A message DSH has taken
  up since is `session/queue-item-not-found`: NOT_FOUND, reason
  `dsh_queue_item_gone`, and the apps say so and read the list again.
- **After a stop** what waits stays until something is sent. "Send now" then
  goes on with the queue (`resumeQueue`, since 0.4.0; before, the message is
  taken out and sent again as a new turn).
- **Editing** keeps to the owner's own words: not an agent's message, nor one
  with files or pictures, which can only be sent now or deleted.
- **Older parts**: the apps offer none of this without `DSHBridge.queue`, and
  say what to update, the plugin or Aide on that computer.

### 7.8 A turn cut short in a tool call (工单 #323; plugin 0.10.1)

How each way a turn can end in the Host reached Aide, run against the
published 0.4.0-rc.1 (`TestRealDSHTurnCut`), before and now:

| The Host | DSH's own log | Aide before | Aide now |
|---|---|---|---|
| killed in a tool call | the call has no result, the turn no end | failed (`agent_crashed`) | the same, and names the call whose outcome is unknown |
| quit in a tool call | the call "aborted", the turn aborted, reason `disposed` | **done** | failed: "DSH stopped before the turn ended" |
| stopped in one of its windows | aborted, reason `user` | **done** | interrupted |

- **What is unknown is said**: the turn's failure counts and names the calls
  that had not answered; the apps mark such a call "Result unknown", not done.
- **DSH goes on by itself**: DSH Desktop, open again, may continue the
  session (its optional `session-auto-resume`, or the owner there). Aide has
  no process in it then. So, while a DSH session's last turn is one cut
  short, aided looks at DSH's log of it when that was written to; turns that
  ended there since become turns of the session ("Went on in DSH Desktop"),
  with what they said. The session is done, its failure gone, and whoever
  asked is told.
- **Older interruptions**: "send another message to go on" stands only under
  the session's last turn, not under one it has gone on from.

## 8. Not known yet (to check on the owner's computer)

- What ended the turn of 2026-12-31 09:20:52 (工单 #323): that DSH home's
  session log has the reason in its `turn/end`, and aided's log what aided
  heard.

- That DSH Desktop's Plugins page offers installing from a file (the plugin
  manager takes paths and tarballs; whether its page asks for one).
- Where DSH Desktop keeps its profile when it is not at
  `<DSH home>/profiles/desktop` (then it is not backed up; the app says so).
- That DSH Desktop itself loads the plugin as DSH's `web` profile does
  (§7.6): the `desktop` profile runs only in the app.
- That with plugin 0.10.0 a message sent into a running turn, one queued and
  then changed, sent now or deleted, and a stop with messages waiting do in DSH
  Desktop what they say, and its window shows the same (§7.7).
- That with plugin 0.8.0 a picture and a file sent from the phone and from
  the desktop into a taken-over session arrive in DSH Desktop: the picture
  shown there and seen by a model that takes pictures, the file read by its
  path; and what DSH says for a model that takes none (工单 #315).
- That with plugin 0.7.0 DSH Desktop, left running, lists a DSH task Aide
  starts within seconds, titled and at work, then done, and that it stays
  so when the window is loaded again or the workspace changed (§7.4).
- That with plugin 0.9.0 a DSH task whose result its dispatcher read back is
  gone from DSH Desktop's sidebar, and opens from its archive; and that an
  empty one is deleted at DSH Desktop's next start (§7.5).
- That with plugin 0.5.0 a DSH task archived in Aide is archived in DSH
  Desktop's sidebar within about 20 s while DSH Desktop is open, and stays
  so after DSH Desktop restarts (§7.3).
