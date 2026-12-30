# @aide/dsh-bridge

A DeepSeek Harness (DSH) plugin that lets this computer's Aide take over
DSH sessions: send the owner's messages into a session (queued as its next
turn, or steered into the one that runs, as DSH's own window does), show and
change what waits there, and stop its current turn. It runs inside the DSH Host (DSH Desktop's `desktop` profile)
and calls DSH's own session controller in-process, so the Host that owns a
session is the one that writes it: no second writer, no lock taken behind
DSH's back.

- **Who can reach it**: only this user's aided. It listens on a Unix
  socket in `<DSH_HOME>/aide-bridge/` (0700) or, on Windows, a named pipe
  with a random name; `bridge.json` there (0600) holds the endpoint and a
  random token that every request must carry.
- **What it does**: `hello`, `state`, `prompt` (queue or steer mode, with Aide's
  request id, which DSH records as the message's `rpcId` and uses to drop a
  retry), `cancel`. A prompt DSH has not accepted within 20 seconds fails as
  `timeout`; nothing is left silently pending.
- **Agents both ways** (0.3.0): a prompt from one of the owner's agents
  says, before the text, who wrote it; the plugin registers the tool
  `aide_message_send`, whose sends it keeps for aided (`outbox`,
  `outboxDone`). aided decides who a send may go to (an agent, only from a
  session the owner took over) and sends it; the plugin sends nothing
  itself.
- **Pictures with a message** (0.8.0): `prompt` may name pictures aided saved
  on this computer (`images`: path and type); the plugin reads them and hands
  them to DSH after the text, for the session's model to see. Other files are
  only named in the text, by their paths.
- **Steering and the queue** (0.10.0): `prompt` with `mode` `steer` puts a
  message into the turn that runs, at the agent's next step; `queue` lists
  what the session has not taken yet, and `queueChange` changes a message's
  words, sends it now or takes it back, through DSH's own `updateQueue`.
  `cancel` keeps what waits, as DSH's own stop button does.
- **Aide's sessions, run by DSH Desktop** (0.7.0): a DSH session Aide
  starts is made and run in this Host, through DSH's own services (session
  controller, workspace registry, model, permission presets), and aided
  follows it by the Host's events, over ACP on the same endpoint (`acp`).
  So DSH Desktop lists it at once and continues it as its own. While DSH
  Desktop is closed, Aide can't start one, and says so.
- **The ones from before** (0.4.0): a session another DSH process of Aide's
  wrote is put (`attach`) in the workspace of the folder it works in, made
  when there is none, through DSH's own workspace registry.
- **Archived in Aide, archived in DSH Desktop** (0.5.0): aided asks the
  plugin (`archive`) to archive or unarchive a session Aide runs as the
  owner did in Aide; the plugin asks DSH's own workspace registry
  (`archiveSession`, `unarchiveSession`), which writes DSH's file itself.
  A session at work in DSH Desktop is not stopped: the plugin says it is
  busy, and aided asks again later.
- **Never used, deleted** (0.9.0): aided asks the plugin (`discard`) to
  delete a session Aide made that never got a message, by its id; the
  plugin refuses one that holds anything but what setting it up wrote. DSH
  has no such service (0.4.0's deletes a session whatever it holds), so the
  plugin removes the session's files itself,
  holding DSH's own write lock on it, and has the workspace registry drop
  it. One DSH has open is refused, so it goes at DSH Desktop's next start.
- **DSH 0.2.2 to 0.4** (0.9.1): `engines.dsh` `>=0.2.2-rc.1 <0.5.0-0`; run
  on 0.4.0-rc.1 and 0.3.0-rc.5, Aide's `docs/dsh-takeover.md` §7.6.
- **What it does not do**: read or write DSH's files (sessions, workspaces:
  only through DSH's services; but for deleting a session never used, above),
  change the owner's settings, or talk to
  anything off this computer.
- **Install / remove**: from Aide, which hands installing it to DSH (it
  backs up the profile first, then a DSH task installs it with DSH Desktop's
  plugin manager, restarts DSH Desktop and reports with
  `aided dsh-bridge report`); by hand, in DSH Desktop's Plugins page from the
  package Aide prepared. Turn it off or remove it there too.

Design: Aide's `docs/dsh-takeover.md`.
