# Several accounts for one coding agent

The owner can keep several accounts of a coding agent on a machine and
choose which one Aide uses (工单 #191): Claude Code, Codex and Antigravity.
They do it on the agent's settings page, under 「账号」.

## 1. What an account is

An account is only a folder. Aide makes one for each account the owner
adds, under its data folder:

```
<aided data folder>/accounts/<agent>/<id>
```

`<id>` is 16 hex digits Aide picks. Aide points the agent's process at the
folder with the environment variable the agent reads its home from:

| Agent       | Variable            | What the agent keeps there                        |
|-------------|---------------------|---------------------------------------------------|
| Claude Code | `CLAUDE_CONFIG_DIR` | its sign-in, `.claude.json`, settings, sessions   |
| Codex       | `CODEX_HOME`        | `auth.json`, `config.toml`, threads               |
| Antigravity | `GEMINI_HOME`       | `antigravity-acp/settings.json`, its server's sessions |

The agent writes its own sign-in into the folder when the owner signs it in.
**Aide never reads, copies, moves or rewrites a credential**: not from the
agent's normal home and not from an account's folder. An account is never
made by copying a login from somewhere else.

「系统默认」 (id `""`) is the agent's normal home: Aide sets no variable, so
the agent runs exactly as it does without accounts. It is the active one
until the owner selects another.

A new account's folder starts empty. The agent's own settings in its normal
home (Codex's `config.toml`, Claude Code's `settings.json`, its MCP servers)
do not apply in it; the owner sets them in the account if they want them.

## 2. What the active account applies to

One account of each agent is active (`AgentStatus.active_account`).
Selecting another is a setting that grants nothing. The active account is
used by:

- **new sessions**: a session records the account it starts with (the
  `account` column of the sessions table) and keeps it for its life. When
  its process starts again (an idle process stopped, a resume after aided
  restarts), it gets the same folder, whatever account is active then;
- **checks**: version, sign-in state, models;
- **signing in from Aide** (Claude Code, Antigravity);
- **plan usage**;
- **model probes**: Claude Code's model list, Codex's `app-server`
  catalog, Antigravity's model catalog.

Selecting an account checks the agent again at once (`Machine.recheck`).
Sessions running at that moment keep their account.

A session continued from Claude Code's own list (#181) stays on the system
default, because that conversation lives in the normal home.

## 3. Nothing carries over between accounts

What is kept about an agent is kept per account. Each item is stored under
`<agent>` for the system default and `<agent>@<id>` for an added account:

- the models a check found (`agent_models/`);
- what a run showed of the sign-in (`agent_signin/`);
- plan-usage readings (`claude_usage`, `agent_usage/`).

After switching, the status shows only the new account's own readings. If
it has none yet, it shows none, never the last account's.

Antigravity's scoped model catalogs are keyed by the environment they were
observed in, `GEMINI_HOME` included, and only those of the active account
are listed.

Usage for an added Claude Code account comes from two sources:

1. Claude Code's cache in that account's `.claude.json`, read alone. The
   normal home's `~/.claude.json` belongs to the system default.
2. `claude -p /usage` run with the account's folder.

The usage endpoint is not asked for an added account. That source needs the
token, which Aide never reads from an account's folder.

A check that started under one account and finished after the owner
switched is not taken for the new account, nor after switching back to the
first one: only a check that began after the last switch counts. The same
holds for a plan-usage reading. After a switch, Claude Code's plan usage is
read once the new account's check has found it signed in.

A test run (Run Test) or a sign-in from Aide belongs to the account that
was active when it started, even if the owner switches while it runs.

### Every account's name and usage, read only (工单 #294)

Each `AgentAccount` in the status also carries the account's name as the
agent says it (`signed_in_as`), its own plan usage (`usage`) and whether the
agent gives none for it (`no_usage`). The apps list them on the agent's
entry: the desktop's machine page and the agent's accounts section, the
Android agent page. This only shows; it changes nothing about which account
is active.

- The active account's are the agent's own: its check's `signed_in_as`, its
  usage as above. When its check names no account (Codex's), the name alone
  is asked as below.
- Every other account is asked with its folder, never the provider's own
  (`AccountReader`): Claude Code's `claude auth status` and the
  usage sources above (the usage endpoint for the system default alone);
  Codex's `app-server` `account/read` and `account/rateLimits/read`;
  Antigravity's settings and its server's `/usage` (it never names an
  account).
- Paced (`rust/crates/aide-machine/src/accountusage.rs`): one round at a time reads the accounts
  due one after another, 10 seconds apart; an account is due 15 minutes
  after it was last asked, a reading kept from when it was active counting.
  A read that fails keeps the last reading, stale, with when it was read.
  Good readings are kept where the active one's are, so switching shows the
  newest of either.

## 4. Operations (owner only)

`MachineAdminService.ChangeAgentAccount` takes one change, and
`LocalService.ChangeMachineAgentAccount` carries it to a machine:

- **add** `label`: makes the folder, empty, and keeps the account. The
  desktop then starts the agent's sign-in to it, for an agent Aide signs in.
  For Codex it shows the command to run on that machine:
  `CODEX_HOME='<dir>' codex login`. On Windows (PowerShell) it is
  `$env:CODEX_HOME='<dir>'; codex login`. Aide does not sign Codex in
  itself (`StartAgentLogin` refuses Codex).
- **rename** `id`, `label`: a label is one line of 1 to 40 characters.
- **select** `id` (`""` is the system default). This is refused while a
  sign-in of the agent is under way.
- **remove** `id`: forgets the account and deletes **only** the folder Aide
  made for it. Removal is refused in these cases:
  - the account is the active one (select another first);
  - a sign-in to it is under way or being set up;
  - a session's process using it is running or starting, or a test run is
    using it.

  An id that is not 16 hex digits is never taken for a path. A link inside
  the folder is removed without being followed. A later session that
  started with a removed account fails to start and says why; it never
  falls back to another account.

`StartAgentLogin` takes an `account`, which is `""` for the active one. A
sign-in to an account that is not active is checked by itself:

- Claude Code: `claude auth status` with the account's folder;
- Antigravity: its server's `authenticate` answer.

The result is kept on that account's row. `AgentLogin.account` says which
account a sign-in is for.

These operations go through owner-only admin RPCs rather than a signed
settings command (`AdminCommand`). Adding and removing make and delete
folders on the machine, and adding has to answer with the new account's id.
Keeping select alongside them keeps all four changes on one path.

## 5. Status

Each agent that takes accounts reports:

- `AgentStatus.accounts`: the system default first, then the added
  accounts. Each has its id, label, folder, the sign-in state its last
  check found (`AgentAccountSignIn`), when it was checked, and, for Codex,
  the command that signs it in.
- `active_account`.
- `account_variable`.

For the active account, the sign-in state is that of the agent's current
check. For the others, it is what was last seen: either when the account
was last active, or from a sign-in or a session of it.

## 6. Code

- `rust/crates/aide-provider/src/home.rs`: `Home` and `Homed`. Claude
  Code, Codex and the ACP provider (Antigravity only) hold a `Home`. It adds
  the account's variable to what they run themselves.
- `rust/crates/aide-machine/src/agentaccounts.rs`: the accounts, their folders,
  switching and removal. `account_env` is the variable a session's process
  is given.
- `rust/crates/aide-machine/src/sessions.rs`: records a session's account and gives its
  process that account's folder.
- Desktop: `apps/desktop/src/renderer/src/bots/AgentAccounts.tsx`, on the
  agent's settings page.
- Tests:
  - `rust/crates/aide-machine/src/tests_m42.rs` and
    `src/sessions/accounts_tests.rs` (also switching or removing while a
    check, a start or a sign-in is under way);
  - each provider's account folder: `rust/crates/aide-provider/tests/claude.rs`,
    `tests/codex.rs` and `src/acp/antigravity/tests.rs`;
  - `apps/desktop/e2e/accounts.spec.ts` (world: `accounts_world` in
    `rust/crates/aide-e2e/src/signins.rs`).
- The scripted agents keep their sign-in in the account's folder:
  - `fakeacp` with `FAKE_ACP_AUTH_HOME=1`;
  - `fakeclaude` with `CLAUDE_CONFIG_DIR`.

## 7. Not covered

Some features read the agent's own files outside the account machinery:

- Codex archiving a thread in its own apps runs with the **active**
  account, not the session's. A thread of another account is not found
  there.
- The Claude desktop app's session index and Claude Code's and
  Antigravity's own session lists (#181, #184) keep reading the normal
  home.
