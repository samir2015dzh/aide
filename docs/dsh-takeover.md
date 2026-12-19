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
next turn (`mode: 'queue'`), as one typed in DSH would be.

## 2. The bridge

- **Endpoint**: a Unix socket in `<DSH home>/aide-bridge/` (0700), or on
  Windows a named pipe with a random name. `bridge.json` there (0600) holds
  the endpoint and a random token; every request carries the token.
- **Protocol** (one JSON object per line, version 1): `hello` (version,
  which DSH services the Host has, and `features` beyond the first
  plugin: `options`, `selections`, `from`, `outbox`, `attach`, `archive`, `show`), `state {sessionId}` (whether the
  session's Agent runs in this Host), `prompt {sessionId, requestId,
  text, model?: {provider, model, effort?}, permission?}`, `options
  {sessionId}`, `cancel {sessionId}`, `outbox {waitMs}`, `outboxDone
  {id, ok, …}`, `attach {sessionId, title?}` (plugin 0.4.0: a session Aide
  started, in DSH Desktop's sidebar, §7.2), `archive {sessionId, archived}`
  (plugin 0.5.0: archived in Aide, archived there, §7.3), `show
  {sessions: [{sessionId, running, title?}]}` (plugin 0.6.0: live in open
  windows, §7.4).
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
- **Request ids** start `aide-`. DSH keeps the id as the message's
  `rpcId` and drops a second message with the same one, so a retry can't
  send twice; and Aide reads a message with such an `rpcId` as sent from
  Aide: by the agent the machine recorded for that id (below), else by the
  owner.
- **No silent waits**: the plugin gives DSH 20 seconds to accept a message
  and then answers `timeout` (DSH's own web page was measured to hang
  silently on a held lock); aided gives each call a deadline.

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
  each with what to do; nothing is left pending.
- `InterruptDSHSession`: the live Agent's `cancel({kind: 'user'})`.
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
  running (DSH Desktop closed, or the plugin off), running, incompatible.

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
install itself in `install.json`). aided's DSH loop (every 5 s) checks the
agents again when a report comes and when the plugin starts answering, so
the Connect page follows without the owner asking: DSH at it (with its
task to open), failed (DSH's reason as written), installed but not answering
(restart DSH Desktop), installed. A task that ended without a report shows
as failed, saying to open it.

**By hand**, folded under 让 DSH 装好它 for when DSH can't: Aide prepares
(`aided dsh-bridge prepare`, `PrepareDSHBridge`): it backs up DSH's
configuration files (the DSH home's and each profile's `package.json`,
`cordis.patch.yml` and the like; not sessions or packages) into
`<DSH home>/aide-bridge/backups/<time>`, and writes the plugin's package
there (aided carries it: `apps/dsh-bridge/embed.go`). The owner installs
that file in DSH Desktop › Plugins and restarts DSH Desktop.
`aided dsh-bridge status` says whether the plugin answers.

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

## 5. Apps

On a DSH session's page (desktop and Android): a 接管 switch, which asks
first what it means; taken over, a box to write in, Send, and Stop while a
turn runs. On the desktop, above the box, the model (with its effort) and
the permission preset the session goes on with, from the plugin's
options (left as they are unless changed); Android sends without them. A failed send says it was not sent and why, keeps the text, and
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

Aide runs DSH as `dsh --profile acp`: another DSH process, writing the
session to the DSH home DSH Desktop reads. DSH Desktop's sidebar groups
sessions by workspace (`@deepseek-ai/dsh-workspace`), and groups the
history only on its very first start: a session written later is in no
workspace, and an open window learns of a session only from its own Host
(`api-session/added`) or by pulling the list again. DSH's own import of
chats into a workspace does the same as this: `attachSession`, then the
list again.

So aided, once the plugin answers and then as sessions start (§7.4; with
a plugin before 0.6.0, between two outbox waits, up to 20 s later), asks the plugin (`attach
{sessionId, title?}`, feature `attach`) for each DSH session of Aide's not
placed yet (`dsh-attached/<ref>` in its store): the plugin reads the
session's header from DSH's session store (`sessionPersistence.stat`),
finds the workspace of its folder (`workspaceRegistry.resolveByPath`) or
makes one (`create`, titled `<project> · Aide` for a worktree), puts it
there (`attachSession`, which DSH checks against the header's folder), and
tells open windows with its row (`api-session/added`). The sessions from before
are placed the same way (backfill), but those whose folder is gone (a
removed worktree: "gone"). A session DSH has not written yet (it writes on
the first message) is asked again every second for its first two minutes,
then every minute. Not the install task's
own session, nor subagents'. aided writes nothing of DSH's for it.

What it does not do: a worktree's workspace stays in the sidebar after
the worktree is removed (DSH shows it as missing; the owner removes it
there); a session Aide runs is held by Aide's DSH process (DSH's write
lock), so DSH Desktop shows it but continues it only once Aide has let the
process go (idle 10 minutes, or the session stopped): until then DSH says
another instance of the app is using it. Continued in DSH Desktop, it is
held there in turn, and DSH refuses Aide's next turn in it the same way
until DSH Desktop lets it go.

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

### 7.4 Live, without a restart (工单 #300; plugin 0.6.0)

Read from DSH's source at the tag `dsh-v0.3.0-rc.4`, and run: the plugin's
host code against that tag's own session store, JSONL persistence,
workspace registry, session controller, event forwarding, the window's
session manager and its sidebar tree, with a second persistence holding the
session's write lock as `dsh --profile acp` does (not DSH Desktop itself).

- **A window takes a row at any time.** `api-session/added` is in DSH's
  forwarded events (`packages/api/remotes/src/remote-events.ts`), and the
  window adds or updates the row it carries
  (`SessionManager.handleSessionAdded`): no restart.
- **What was missing (0.5.1)**: the row came from DSH Desktop's own list,
  which has another process's session untitled (the title is in a
  projection cache DSH Desktop reads at its start) and never running; it
  went out once, so a window that pulled the list again lost what it had;
  and aided asked only between two 20 s outbox waits, then a minute later
  when DSH had not written the session yet.
- **Now** aided has a second connection for the sidebar. A DSH session
  that is new, or whose status or title changed, wakes it as the store
  commits it; it places what is not placed, then says what it runs (`show`:
  sessions at work, or lately so within a day, at most 200), again every
  10 s. The plugin sends each changed row to the open windows with Aide's
  title and whether a turn runs (a turn that waits for an answer does, as
  DSH counts it), an unchanged one again now and then (9 s running, 60 s
  not), and ends the running ones after 45 s without a word from aided. A
  session open in DSH Desktop itself is left to DSH.
- **Why not have DSH Desktop start the session** (`sessionController.create`
  in-process, which a plugin can call): DSH Desktop's Host would then own and
  run it, and Aide's ACP line (its questions, permissions, modes, resuming,
  the process Aide stops) would have to be built anew on it.
- **What the window decides itself**: a workspace new to it is shown folded
  (`WorkspaceBrowser.tsx`, `groupExpansion`), so a worktree session's is one
  click from its row; a workspace lists its first 5 sessions and those at
  work, the rest under Show more. DSH's unread mark on a finished turn comes
  only from turns its own Host ran.

## 8. Not known yet (to check on the owner's computer)

- That DSH Desktop's Plugins page offers installing from a file (the plugin
  manager takes paths and tarballs; whether its page asks for one).
- Where DSH Desktop keeps its profile when it is not at
  `<DSH home>/profiles/desktop` (then it is not backed up; the app says so).
- That DSH Desktop loads the plugin and its services answer as read above
  (the plugin was not run inside a real DSH here: running DSH is not allowed
  in the environment this was built in).
- That on DSH 0.3.0 DSH Desktop installs plugin 0.4.0, and a DSH task Aide
  starts shows in its sidebar within about 20 s, in its folder's workspace,
  and opens there (§7.2).
- That with plugin 0.6.0 DSH Desktop, left running, shows a DSH task Aide
  starts within seconds, with its title and as running, then as done (§7.4).
- That with plugin 0.5.0 a DSH task archived in Aide is archived in DSH
  Desktop's sidebar within about 20 s while DSH Desktop is open, and stays
  so after DSH Desktop restarts (§7.3).
