# Google Antigravity through official ACP

Aide runs Google's **standalone ACP server**, not the Antigravity desktop
app, the `agy` terminal UI, or a third-party model proxy. Its agent ID is
`antigravity`. Google distributes the server and its companion
`localharness_external` together in the
[ACP registry](https://github.com/agentclientprotocol/registry/blob/main/antigravity-acp/agent.json).
Keep both files in the same directory.

## Install on the machine that runs the work

**From Aide** (工单 #133): Connect › Antigravity › *Install Antigravity ACP
Server*. The machine reads the official ACP registry afresh, downloads its
`antigravity-acp` archive for the platform from Google, checks it against
the registry's SHA-256, unpacks it whole (with `localharness_external`, its
files' modes kept) into the folder below where the built-in agent looks
(`~/.local/share/antigravity-acp/`, Windows `%LOCALAPPDATA%\antigravity-acp\`),
and is done only once the agent is detected there. It is never installed as
a custom agent beside the built-in one. What is left is signing in, which
only the owner can do (below). By hand:

Download the archive for your platform from the registry. Check its SHA-256
against that entry before extracting it. Aide finds the server on the
login shell's PATH, or under `~/.local/share/antigravity-acp/` (the same
directory relative to the user's home on Windows).

| Platform | Registry target | Executable |
| --- | --- | --- |
| Apple silicon | `darwin-aarch64` | `agy_acp_server.par` |
| Intel Mac | `darwin-x86_64` | `agy_acp_server.par` |
| Linux ARM64 | `linux-aarch64` | `agy_acp_server.par` |
| Linux x86-64 | `linux-x86_64` | `agy_acp_server.par` |
| Windows ARM64 | `windows-aarch64` | `agy_acp_server.exe` |
| Windows x86-64 | `windows-x86_64` | `agy_acp_server.exe` |

For example, the **Apple silicon 1.4.5** build tested on 2026-11-01:

```sh
mkdir -p "$HOME/.local/share/antigravity-acp"
archive=$(mktemp -t antigravity-acp)
curl -fL https://dl.google.com/agy-extensions/releases/macos/agy-acp-server-1.4.5-darwin-arm64.zip -o "$archive" &&
printf '%s  %s\n' 886fff7767d08994ca39eb02c3d01a7532c7325a94aa33aaf52d52068733284f "$archive" | shasum -a 256 -c - &&
  unzip -o "$archive" -d "$HOME/.local/share/antigravity-acp" &&
chmod +x "$HOME/.local/share/antigravity-acp/agy_acp_server.par" "$HOME/.local/share/antigravity-acp/localharness_external"
rm "$archive"
```

Other platforms must use their own archive and checksum, not this example.
On Linux, Aide adds the registry's `--uid=` argument.

Since 2026-12-03 the registry may also name an Antigravity CLI release for
antigravity-acp (registry #834): a `.tar.gz` with `antigravity` on macOS
and Linux, the `cli_windows_x64.exe` / `cli_windows_arm64.exe` download
itself on Windows, run as `acp --process-per-session`. Aide installs it the
same way, in the same folder, and the built-in agent runs it there with
those arguments (it looks for it before the older server; an `antigravity`
on PATH, the desktop app's launcher, is not used). On Windows, extract
the whole ZIP, including companion executables and libraries. Do not copy
just the server into PATH. Installation and updates are explicit: Aide
does not download or silently update Google's runtime.

## Sign in

Run as the same OS user that runs Aide's machine:

```sh
aide agent login antigravity
```

Open the Google login link printed in the terminal and finish authorization.
The desktop app's Antigravity page also offers **Run in Terminal** when no
authentication method is configured. The iPhone shows the command to run
on the machine. The login command does not require the Aide login and does
not create a model conversation. Ctrl+C stops the login process.
The packaged macOS app runs its bundled CLI for this button, so a separate
Aide CLI installation is not required.

The official server saves authentication itself. Aide does not import
desktop credentials or handle OAuth tokens. In our 1.4.5 test, the desktop
app's existing login did not replace this initial ACP authorization. A new
ACP process subsequently reused and refreshed its own login successfully.

Personal Google login is the default. To select another method advertised
by the server:

```sh
aide agent login antigravity --method oauth-business
aide agent login antigravity --method gemini-api-key
aide agent login antigravity --method agent-platform
```

These methods require Google's corresponding account, API-key environment,
or Cloud configuration; follow the
[Google authentication documentation](https://antigravity.google/docs/install).
Aide validates that the server offers the requested method before calling
`authenticate`. A configured business/API-key method is preserved during
normal sessions; Aide does not automatically switch it to personal OAuth.

The server uses `$GEMINI_HOME/antigravity-acp/settings.json`, defaulting to
`~/.gemini/antigravity-acp/settings.json`. Discovery checks whether an auth
method has been selected; credentials are validated by the server when a
session starts. An expired/revoked login can therefore still require signing
in again. Session authentication errors include the login command.

If installing a new macOS build still leaves Antigravity under “not installed,”
check the **machine's Aide version**, not just the app version. A signed
installation's registered LaunchAgent rejects an ad-hoc replacement (`launchctl`
reports exit 78), leaving the UI with its previous machine snapshot. Build the
replacement with the same Developer ID team and the signer's provisioning
profile as described in [Development](development.md#releases), then verify
that the running machine reports the new version before rescanning. The macOS
build records its version in the LaunchAgent environment so ServiceManagement
re-evaluates cached launch constraints after a replacement. The agent
icon is dimmed while it is in the not-installed list.

## Use through Aide

Allow `antigravity` in the project's agents and in the calling client's
grant, or use an existing grant that allows all coding agents. Refresh the
machine's agent list after installation/login.

```sh
aide project list
aide session start --project demo --agent antigravity --wait \
  --prompt "Create a README describing this project"
aide session send <session-id> --wait --message "Add a usage example"
aide session interrupt <session-id>
```

`--model` accepts an ID offered by the official server. In the tested account
these included `gemini-3.8-flash` and `gemini-4-argon`; availability depends on
Google and the account. Omitting it uses the server's default. Model IDs are
validated against the session's ACP config options, not a hard-coded list.

### Discover models without inference

`aide agent list --agent antigravity -o json` (also `coding_agent_list`)
returns **`model_catalogs`**, separate from machine-wide `models` and
`default_model`. ACP choices can depend on the account, client and workspace;
one session's choices must not become a machine-wide entitlement list.
The desktop agent page shows these read-only observations, their source and
time, unknown states, and expiry; it does not turn them into global defaults.
No model directory is hard-coded, no client identity is impersonated, and
Aide never reads private credential/model caches to build this list.

Discovery starts the installed official process in a new empty temporary
directory and calls public `initialize` with Aide's real client identity.
It calls [`session/options`](https://github.com/agentclientprotocol/agent-client-protocol/blob/main/docs/rfds/session-options.mdx)
**only** if `sessionCapabilities.options` is advertised. This public method
is still unstable. No authentication flow is initiated, no MCP servers are
passed, tool permission requests are denied, and discovery never calls
`session/new`, `session/prompt`, or changes configuration. The official runtime
may contact Google, refresh its credentials, write logs, or run startup hooks;
this is not an offline/static scan. The temporary directory and process are
removed after the query.

On 2026-11-16, local Apple silicon ACP **1.4.5** returned `loadSession` and
session `list`, `additionalDirectories`, and `resume` capabilities. It did
**not** advertise `options`, `close`, or `delete`. Only `initialize` was sent
for this real-runtime check; no real model availability or quota was tested.
For this runtime, discovery reports `session_required`. A model catalog is
then learned from a normally authorized session's public
[`configOptions`](https://agentclientprotocol.com/protocol/v1/session-config-options),
including grouped choices and later `config_option_update` notifications.
There is no implicit throwaway session, even on a failed/unsupported query.

Each catalog contains:

- `scope`: `isolated` for the empty-directory query, otherwise `project/session`.
  A provider used outside the machine kernel uses an opaque workspace hash.
  Workspace observations are kept separate; remote clients see only those
  whose sessions they may read, and only for agents in their grant.
- `source`: `acp_initialize`, `acp_options`, `acp_session`, or `acp_update`.
- `state`: `known`, `unknown`, `session_required`, `auth_required`, `timeout`,
  or `error`. Only `known` with zero models means a known empty selection.
  Missing options never mean the account has no models. Raw server errors and
  stderr are not included in discovery results.
- `models`: exact option values/labels from the server, each with its
  reasoning efforts (工单 #197). The server offers a family of thinking-level
  variants (`gemini-4-carbon-low`, `-medium`, `-high`…) as one model plus a
  `thought_level` option, and that option for the session's current model
  only. The same answer's superseded `models` field lists every concrete
  variant, from which the server itself groups them; Aide reads each family's
  levels from it the same way (a trailing level, or the server's table of
  legacy ids; two or more variants; a family not itself a listed model), so a
  model other than the default has its efforts before it is first chosen. The
  current model's own option stands where there is one, and an update (which
  tells the current model's only) keeps the levels known before. Nothing is
  guessed for a model with no variants listed. A session's `effort` is set
  through that option after its model, and refused at the start if the agent
  does not offer it. The desktop's composer and the Android app's (工单 #203)
  take the models and their efforts from the latest `known` catalog, the
  default model's efforts when no model is chosen.
- `default_model`: the initial selection of a **new** session, before any
  per-session override; never a default inferred from a resumed session or
  subsequent model change. `current_model` tracks the current selection.
  Both are contextual observations, not a global account preference.
- `observed_at_unix_ms`, `expires_at_unix_ms`, and (CLI/tools) `stale`: five-minute
  freshness. A failed refresh can retain the last model observation, explicitly
  expired and with the failure state. Empty timestamps mean never observed.

The cache is in memory only, bounded to 32 observations, and isolated by
runtime path/file version, session/workspace, and non-secret routing context
(`HOME`, `GEMINI_HOME`, Cloud project/location/config directory). Agent checks
query on demand, not on a background timer; repeated checks within five minutes
do not restart the runtime. Restarting the daemon forgets observations.
An external account switch inside the same configuration directory cannot be
detected without a suitable official API: timestamps are not proof of unchanged
authentication or remaining quota. The actual session always validates its
model against the server's own options; cached catalogs do not enable strict
machine-wide model rejection.

Google now also documents [`agy models`](https://antigravity.google/docs/models/)
and structured `--output-format json` output for the separate CLI. Aide does
not import those results into this ACP catalog: the runtime/authentication may
differ, and Google's [ACP client restrictions](https://antigravity.google/docs/ide/extensions/acp/)
can further limit which models it offers. No installation/migration to `agy`
is performed by model discovery.

Each session uses a long-running stdio ACP process. Aide handles streamed
replies, tool events, token usage, permission requests, cancellation and
resumption. The server's **default** permission mode is selected explicitly
on both new and resumed sessions; Aide never chooses auto-edit/YOLO or
persistent `allow_always` permissions. Commands are extracted from Google's
`CommandLine`/`command_line` fields, and terminal output from `combinedOutput`.
ACP does not support steering a running turn in this adapter; Aide queues
the next message until the turn ends.

### Aide's permission presets

On top of the server's own permission mode, Aide applies one of three presets
to every tool request the agent asks permission for:

- `read-only`: reads and searches only.
- `workspace-write` (the default, also used when a session names no mode):
  reads, searches, and edits whose files resolve (symlinks included) inside
  the session workspace. An edit that names no file is refused, because Aide
  cannot check where it lands. Shell commands and network access are refused:
  Aide cannot keep an Antigravity command inside the workspace or offline, so
  it does not pretend to. Start the session in `danger-full-access` to run
  tests, builds or other commands.
- `danger-full-access`: everything the server allows.

A refusal answers the agent's `session/request_permission`. If the agent
runs a tool without asking first, Aide cannot stop that call: it reports
the denial as an error event naming what ran, and cancels the turn.

## Verification and limits

The opt-in tests use real Google requests and consume account quota:

```sh
# Official server through the real relay, daemon and aide CLI:
AIDE_REAL_CLI=1 go test ./e2e -run '^TestAntigravityACP$/real$' -count=1 -v -timeout=10m

# Denied edits, cancellation, streamed replies, attachments and process resume:
AIDE_REAL_CLI=1 go test ./internal/provider/providertest \
  -run '^(TestAntigravityPermissions|TestTwoTurns|TestDraftsAddUpToMessages|TestAttachedFiles)$/^antigravity$' \
  -count=1 -v -timeout=10m
```

Scripted ACP tests cover registration, auth-state discovery, login cancellation,
permission mode, errors and the relay flow without Google access. The desktop
onboarding test covers the Antigravity row and login command.
The iPhone `testAntigravitySetup` UI test covers joining a real test relay,
opening the machine's Antigravity page and displaying the login command.
On 2026-11-01, the real-agent tests above, desktop onboarding and iPhone UI
test all passed on Apple silicon with official server 1.4.5. Linux and Windows
runtime behavior has not been exercised on this machine.

Google ACP 1.4.5 can emit an edit under a second tool ID, then report its
original approval ID as `failed` with “Tool call was approved but never
executed,” even though the edit completed. Aide preserves that upstream
tool result rather than hiding errors; inspect the completed edit and the
session diff. A successful turn and verified file contents remain distinct
from that individual tool event. Desktop-app private RPCs are not used as a
fallback.
