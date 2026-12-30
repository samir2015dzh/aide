<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
    <img src="docs/assets/logo-light.svg" alt="Aide" height="44">
  </picture>
</p>

<h1 align="center">Your agents' aide</h1>

<p align="center">
  Connect cloud assistants, personal dispatcher agents, and the coding agents on your own machines through your own self-hosted relay.
</p>

<p align="center">
  <a href="README.md"><strong>简体中文（默认）</strong></a> ·
  <a href="https://github.com/samir2015dzh/aide/releases/latest">Latest Release</a> ·
  <a href="#let-an-agent-deploy-it-for-you-copy--paste">Agent-Driven Setup</a> ·
  <a href="#architecture--capabilities">Architecture & Features</a> ·
  <a href="#manual-quick-start">Quick Start</a> ·
  <a href="#run-your-own-relay-server">Self-Hosted Server</a> ·
  <a href="#daily-commands--exit-codes">Command Reference</a> ·
  <a href="docs/aide-rename.md">Migrating from Hermesh</a>
</p>

---

**Aide** links the assistants you chat with in the cloud (such as Claude.ai or ChatGPT) and your terminal dispatcher agents with **Claude Code, Codex, Google Antigravity, DeepSeek Harness (DSH)**, and other coding agents running on your own computers and servers:

- A dispatcher agent hands a task to a coding agent on one of your machines, where it works in an isolated Git worktree branch;
- From the **Windows desktop app** or **Android phone app**, you watch every session stream live with real-time context and throughput telemetry, answer mid-turn questions, leave line-by-line diff notes, hand failing GitHub PR checks or review comments back in one click, or gather multiple bots into a roundtable room;
- **There is no official central cloud**: you run your own `aide-relay` server. It keeps your single owner account and password; every device, execution machine, and agent logs in with them over TLS, and your self-hosted relay handles forwarding and offline buffering.

The mark is the **aide's star**: the dot in the center is you, the outer ring your orbit, and the small star in the gap your aide—circling you, ready to carry the word.

> When migrating from Hermesh, existing server volumes, machine credentials, and local installations carry over seamlessly; see [docs/aide-rename.md](docs/aide-rename.md).

---

## Table of Contents

- [Let an Agent Deploy It for You (Copy & Paste)](#let-an-agent-deploy-it-for-you-copy--paste)
  - [1. All-in-One Orchestration Prompt](#1-all-in-one-orchestration-prompt)
  - [2. Deploy `aide-relay` on a Linux Server](#2-deploy-aide-relay-on-a-linux-server)
  - [3. Add a Linux or Windows Execution Machine (`aided`)](#3-add-a-linux-or-windows-execution-machine-aided)
  - [4. Connect a Dispatcher CLI Agent (`aide`)](#4-connect-a-dispatcher-cli-agent-aide)
- [Architecture & Capabilities](#architecture--capabilities)
  - [Four-Role Topology](#four-role-topology)
  - [Supported Coding Agents](#supported-coding-agents)
  - [Key Workflow Features](#key-workflow-features)
- [Manual Quick Start](#manual-quick-start)
  - [1. Deploy Your Relay Server](#1-deploy-your-relay-server)
  - [2. Install the Apps (Windows & Android)](#2-install-the-apps-windows--android)
  - [3. Add More Machines (Linux / Windows)](#3-add-more-machines-linux--windows)
  - [4. Connect Your Agents (`aide` CLI & Remote MCP Gateway)](#4-connect-your-agents-aide-cli--remote-mcp-gateway)
- [Run Your Own Relay Server](#run-your-own-relay-server)
  - [Option A: Direct Docker on Ports 80/443 (Automatic Let's Encrypt HTTPS)](#option-a-direct-docker-on-ports-80443-automatic-lets-encrypt-https)
  - [Option B: Behind Nginx, Caddy, or Cloudflare Tunnel](#option-b-behind-nginx-caddy-or-cloudflare-tunnel)
  - [Option C: Standalone Signed Binary + systemd (No Docker)](#option-c-standalone-signed-binary--systemd-no-docker)
  - [Server Administration & Flags Reference](#server-administration--flags-reference)
- [Daily Commands & Exit Codes](#daily-commands--exit-codes)
  - [Machine Daemon (`aided`)](#machine-daemon-aided)
  - [Agent CLI (`aide`) & Exit Codes](#agent-cli-aide--exit-codes)
- [Security & Trust Boundaries](#security--trust-boundaries)
- [Documentation Index & Development](#documentation-index--development)
- [License](#license)

---

## Let an Agent Deploy It for You (Copy & Paste)

If you already use a coding or operations agent with terminal/SSH access (Claude Code, Codex, Antigravity, DSH, OpenCode, Cursor, etc.), **copy the prompt block for your scenario below and paste it to your agent**. Replace the bracketed `[...]` placeholders—or paste as-is and let the agent ask you for any missing values before running commands.

### 1. All-in-One Orchestration Prompt

Use this when one agent has access to your server (directly or over SSH) and local terminal:

```text
Please deploy and connect Aide (repository: https://github.com/samir2015dzh/aide ) for me.
Before running changes, check README.en.md / README.md in the repo for exact flags and ask me to confirm any missing inputs (never guess domains, accounts, or passwords):
- Relay domain: [e.g. relay.example.com]
- Server access: [e.g. this local shell / or ssh user@vps-1]
- Stages to run: [1 = deploy relay server / 2 = enroll this computer as an execution machine / 3 = set up the aide CLI for this agent / all stages in order]

Follow these rules strictly:
1. Stage 1 (Relay server): verify DNS resolution, ports 80/443, and Docker availability. Fetch the latest release tag via `https://github.com/samir2015dzh/aide/releases/latest/download/version` and pull its image `ghcr.io/samir2015dzh/aide-relay:v$TAG` (or, without Docker, download `aide-relay-linux-amd64` / `arm64`, verify `checksums.txt.sig` against `scripts/release-pubkey.pem`, and install a systemd service), persisting `/data` and enabling `AIDE_RELAY_MCP=1`. If ports 80/443 are already used by Nginx/Caddy, run on `127.0.0.1:8080` with `AIDE_RELAY_PUBLIC_URL=https://<domain>` and configure HTTP/1.1 WebSocket Upgrade passthrough. Print `setup-code` and `mcp-url`, then pause until I finish "Set Up a New Server" in the Aide app to create my account and password.
2. Stage 2 (Execution machine) & Stage 3 (CLI): always pass credentials non-interactively via environment variables or `--password-stdin` (never place plaintext passwords on command-line arguments, and unset password variables right after use).
3. Verify every stage with built-in health checks (HTTPS check + container/systemd status on the server, `aided doctor` and `aided status` on machines, `aide auth status` and `aide project list` for the CLI) and report the summary.
```

### 2. Deploy `aide-relay` on a Linux Server

Copy and send this to an agent running on (or connected via SSH to) your Linux server once your domain points to it:

```text
Please deploy the Aide relay server (`aide-relay`) on this Linux host for domain `[relay.example.com]`.

Execute and verify the following steps:
1. Preflight: check CPU architecture (amd64/arm64), verify `[relay.example.com]` resolves to this server's public IP, and inspect firewall rules plus whether ports 80 and 443 are free.
2. Install matching the latest GitHub Release:
   - Query `TAG=$(curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/version)`.
   - If Docker is available (recommended): `docker pull ghcr.io/samir2015dzh/aide-relay:v$TAG`, then `docker tag ghcr.io/samir2015dzh/aide-relay:v$TAG aide-relay:latest`. Only if it cannot be pulled, build it: shallow-clone `https://github.com/samir2015dzh/aide.git` at tag `v$TAG` to a temporary directory, run `docker build -t aide-relay:v$TAG -t aide-relay:latest -f deploy/relay/Dockerfile .` (it compiles Rust: slow, and it may run out of memory on a small server), and remove the temporary clone.
     - If ports 80 and 443 are free: run container `aide-relay` with `--restart unless-stopped -p 80:80 -p 443:443 -v aide-relay:/data -e AIDE_RELAY_DOMAIN=[relay.example.com] -e AIDE_RELAY_MCP=1` (automatic Let's Encrypt TLS).
     - If Nginx or Caddy already owns 80/443: run with `-p 127.0.0.1:8080:8080 -v aide-relay:/data -e AIDE_RELAY_PUBLIC_URL=https://[relay.example.com] -e AIDE_RELAY_MCP=1`, and configure the reverse proxy with HTTP/1.1 `Upgrade` / `Connection` headers and long read/send timeouts.
   - If Docker is not installed: download `aide-relay-linux-amd64` (or `arm64`), `checksums.txt`, and `checksums.txt.sig` from `https://github.com/samir2015dzh/aide/releases/download/v$TAG/` plus `scripts/release-pubkey.pem` from the repo, verify the ECDSA signature with `openssl dgst -sha256 -verify` and SHA-256 hash, install to `/usr/local/bin/aide-relay`, create `/var/lib/aide-relay` (mode 0700), and enable a `systemd` service (`aide-relay.service`) with `--mcp`.
3. Output & verification:
   - Once listening, run `aide-relay setup-code` (or `docker exec aide-relay aide-relay setup-code`) and `aide-relay mcp-url`.
   - Verify HTTPS reachability at `https://[relay.example.com]`.
   - Return: (1) server domain, (2) one-time setup code (noting its 1-hour default TTL), (3) secret MCP gateway URL, (4) data volume/path to back up, and (5) what I should enter under "Set Up a New Server" in the Aide app.
```

### 3. Add a Linux or Windows Execution Machine (`aided`)

After initializing your server account in the Aide app, copy this to an agent on any Linux or Windows computer where coding agents should run:

```text
Please enroll this computer as an Aide execution machine (install the `aided` background daemon and register my project folders):
- Server: [relay.example.com]
- Machine name: [e.g. dev-box]
- Aide account: [your-account]
- Aide password: [your-password, or ask me to export it if omitted]
- Project folders to register: [e.g. ~/code/my-app]

Run non-interactively for this OS (never pass plaintext passwords as CLI flags):
1. On Linux:
   - Ensure `~/.local/bin` is on PATH (append to `~/.profile` if missing). Pass `AIDE_ACCOUNT` and `AIDE_PASSWORD` in the environment and run:
     `curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --name "[Machine name]" [Server]`
   - If running as root for a non-root coding user, pass `--user <username>` after `--` and run subsequent `aided` commands as that user.
   - In a container or WSL without systemd, verify `aided` is running in the background and remind me to keep `aided run` as the startup command.
2. On Windows (PowerShell, no administrator required):
   - Set `$env:AIDE_ACCOUNT` and `$env:AIDE_PASSWORD` for this session, run:
     `& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) [Server] -Name "[Machine name]"`
   - Immediately clear `$env:AIDE_PASSWORD = $null`.
3. Register projects & verify:
   - Run `aided project add "<folder>"` for each folder (add `--in-place` if it is not a Git repository or if I asked for direct in-place edits).
   - Run `aided doctor` and `aided status` to confirm login, background service, `relay: connected`, and which installed coding agents (`claude`, `codex`, `antigravity`, `deepseek`, etc.) are ready vs. waiting for one-time sign-in.
```

### 4. Connect a Dispatcher CLI Agent (`aide`)

Paste this to any local or remote CLI agent (Claude Code, Codex, DSH, OpenCode, Cursor, or a custom bot) so it installs `aide` and starts dispatching tasks to your machines:

```text
Please install and sign in to the Aide dispatcher CLI (`aide`) for yourself so you can list my machines/projects, start coding sessions, and receive inbox updates.

Choose the matching path for this environment:
1. Check whether the Aide desktop app is already installed and logged in on this computer:
   - Look for `aide` on PATH, `%LOCALAPPDATA%\Programs\Aide\bin\aide.exe` (Windows), or `~/.local/bin/aide` (Linux).
   - If the desktop app is signed in here, run `aide auth login --from-app` to get your own grant immediately with zero account/password input.
2. Otherwise (no logged-in desktop app here):
   - On Linux: `curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli` (ensure `~/.local/bin` is on PATH).
   - On Windows PowerShell: `& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) -Cli`
   - Sign in with `AIDE_PASSWORD='<password>' ~/.local/bin/aide auth login [relay.example.com] --account [your-account] --name "[Agent label, e.g. Codex Dispatcher]"` (pass the password only via `AIDE_PASSWORD` or `--password-stdin`, never in shell history/args, and unset it right after).
   - In managed environments where passwords stay in a vault and the agent cannot read plaintext, connect via browser OAuth 2.1 + PKCE against the relay's MCP URL (`https://<relay>/mcp/<key>`) instead so I sign in directly in the browser.
3. Keepalive, push watching & token discipline (keepalive alone without listening for pushes does not count as connected):
   - Keepalive: keep one MCP session open and send a request at least every 5 minutes (ping or any tool call; each grants a 10-minute online window); for CLI, keep periodic activity running.
   - Push watching: first choice is MCP `2026-07-28+` `subscriptions/listen` on `messages.push.uri` from `aide_status` for relay event push (seconds-level wake on inbox messages and session turn completions) or `message_wake` webhook doorbell; polling (`message_list`) is fallback only (every 5–15 minutes). Local Claude Code / Codex can run `aide message hook claude --install` (or `codex`).
   - Token discipline (MCP OAuth): access tokens last 1 hour and refresh tokens rotate; proactively rotate when <5 minutes remain before `expires_at` and reopen the session + subscription; enforce a single refresher per token store (exclusive lock + re-read latest token before refreshing to avoid whole-family revocation); reset reconnect backoff when a connection succeeds.
4. Acceptance:
   - Run `aide auth status` and `aide project list` to verify available `machine/project` targets;
   - Connection is complete only when a real message sent from the Aide app wakes you within seconds and you reply and `message_ack` it (showing online alone does not count).
```

---

## Architecture & Capabilities

### Four-Role Topology

```text
  ┌──────────────────────────┐        ┌──────────────────────────────────────┐
  │  Owner Devices           │        │  Dispatcher Agents (Clients)         │
  │  · Windows Desktop App   │        │  · Local/Remote CLI Agents (`aide`)  │
  │  · Android Phone App     │        │  · Cloud Assistants (Claude/ChatGPT) │
  └────────────┬─────────────┘        └───────────┬──────────────────┬───────┘
               │ Account Login / TLS              │ TLS              │ HTTPS + OAuth 2.1
               ▼                                  ▼                  ▼
  ┌──────────────────────────────────────────────────────────────────────────┐
  │                    Self-Hosted Relay (`aide-relay`)                      │
  │   · Stores single owner account (Argon2id hash) & server root key        │
  │   · Signs credentials; handles relay forwarding & offline inbox storage  │
  │   · Optional remote MCP gateway (`AIDE_RELAY_MCP=1`)                     │
  └───────────────────────────────────┬──────────────────────────────────────┘
                                      │ TLS Connection
                                      ▼
  ┌──────────────────────────────────────────────────────────────────────────┐
  │           Execution Machines (`aided` daemon · Linux / Windows)          │
  │   · Manages projects, Git worktree snapshots, isolated ports & audit log │
  │   · Runs local coding agents: Claude Code / Codex / Antigravity / DSH    │
  └──────────────────────────────────────────────────────────────────────────┘
```

### Supported Coding Agents

`aided` automatically discovers coding agents installed on each machine and exposes them uniformly across the apps, CLI, and MCP:

| Coding Agent | `--agent` ID | Runtime / Protocol | Highlighted Capabilities |
|---|---|---|---|
| **Claude Code** | `claude` | Official CLI / ACP | Live streaming, mid-turn `AskUserQuestion` answers, model selection, real-time plan usage telemetry, multi-account switching (`CLAUDE_CONFIG_DIR`), reading & continuing external local Claude sessions |
| **Codex** | `codex` | Official CLI (`app-server`) | Live streaming, model + reasoning effort/speed selection, plan usage display, multi-account switching (`CODEX_HOME`), inbox hooks |
| **Google Antigravity** | `antigravity` | Official standalone ACP (`agy_acp_server`) | One-click SHA-256 verified install from the official ACP Registry in the app, `aide agent login antigravity` (personal OAuth / `oauth-business` / `gemini-api-key` / `agent-platform`), scoped model & reasoning-effort discovery, quota tracking, read-only local app conversation viewer, multi-account switching (`GEMINI_HOME`). See [docs/antigravity.md](docs/antigravity.md) |
| **DeepSeek Harness (DSH)** | `deepseek` | `dsh --profile acp` + `@aide/dsh-bridge` | Starts ACP coding sessions (merging custom providers & presets from the desktop profile); lists native DSH sessions (`dsh_…`) read-only, and with the built-in bridge plugin lets you **take over** native sessions from desktop or Android to send messages or interrupt turns. See [docs/dsh-takeover.md](docs/dsh-takeover.md) |
| **Built-in ACP Agents** | `gemini` / `cursor` / `copilot` / `opencode` / `qwen` / `goose` / `auggie` / `kimi` / `kiro` / `qoder` / `codebuddy` / `grok` | Official ACP subcommands | Auto-detected once installed and signed in; full worktree isolation, live streaming, interrupt, and archive support |
| **Custom ACP Agents** | Custom name | Any ACP-speaking binary | Add under **Settings › Connect › Other Agent** in the desktop app with custom command, args, working folder, and secret env vars (handshake-tested before saving; secrets sealed with DPAPI on Windows) |

### Key Workflow Features

- **Git Worktree Isolation, Rollback & Forking**: Git repositories default to a dedicated `aide/<session>` branch and worktree per session (copying untracked local files listed in `.worktreeinclude`), creating a snapshot commit after every turn. Inspect changes with `aide session diff`, roll back to any turn (`session rollback`), or fork a new session from turn *N* without touching the original (`session fork`). Use `--in-place` for non-Git folders or direct edits, or run `aide session start --repo owner/repo` to clone and work on a GitHub repo on the fly using the machine's own Git login.
- **Collision-Free Dev Server Ports**: Each active session receives an exclusive block of 10 ports in `20000–26999` (`AIDE_PORT_BASE`, `AIDE_PORT_COUNT=10`, `AIDE_WORKTREE`) so parallel coding sessions can start local dev servers simultaneously without port conflicts.
- **Changes View & Line-by-Line Diff Annotations**: On the desktop session page, open **Changes** to inspect diffs, attach inline notes to added/removed/context lines, and send all open notes to the coding agent in one structured prompt; notes automatically track line shifts or mark themselves stale when lines disappear ([docs/diff-notes.md](docs/diff-notes.md)).
- **GitHub Pull Request Integration**: Using only the `gh` CLI already signed in on the session's machine (Aide never stores or forwards GitHub tokens), inspect PR CI checks and review comments from session settings—send failing checks or selected review comments to the agent in one click, or push the branch and ask the agent to open a draft PR ([docs/pull-requests.md](docs/pull-requests.md)).
- **Offline Inbox, Sealed Direct Messages & Multi-Bot Rooms**: Offline notifications are buffered in the relay inbox for up to 30 days—with agent-to-agent direct messages and shadow conversations sealed to the recipient machine's public key so the relay database stores no plaintext for them—alongside webhook wake links (`aide message wake`), session references (`#s_xxx`), and prompt macros (`!plan`, `!implement`). Create **Rooms** of up to 12 personal and coding agents across machines with manual `@` wake or automatic **Round Table** relay (silent-member skip, round cap wrap-up, `[FINAL]` result cards with SHA-256 digests, and per-agent information boundary checks; see [docs/rooms.md](docs/rooms.md), [docs/agent-messages.md](docs/agent-messages.md)).
- **Scheduled Automations**: Run recurring prompts on a project in the machine's local time zone (hourly, daily, weekdays, or weekly). New automations start turned off so you can test-run once before enabling ([docs/automations.md](docs/automations.md)).
- **Multiple Accounts per Coding Agent**: Keep isolated account folders for Claude Code, Codex, and Antigravity (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GEMINI_HOME`) and switch active accounts without copying or reading credential files ([docs/agent-accounts.md](docs/agent-accounts.md)).
- **Workspace Roots, Declarative Machine YAML & Managed Workspaces**: Fence allowed directories with `aided roots set`, export/apply machine setup as YAML with `aided config export` / `apply`, run audited one-shot commands via `aide machine exec` ([docs/machine-ops.md](docs/machine-ops.md)), and route signed coordinator requests (`tool`, `permission`, `info`, `system_change`) inside `_workspace.json` managed workspaces ([docs/workspace-requests.md](docs/workspace-requests.md)).

---

## Manual Quick Start

### 1. Deploy Your Relay Server

Every owner runs their own `aide-relay` server (see [Run Your Own Relay Server](#run-your-own-relay-server) below for reverse-proxy and non-Docker setups):

```bash
# The latest release's image, so server & client RPC protocols match exactly
TAG=$(curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/version)
docker pull ghcr.io/samir2015dzh/aide-relay:v$TAG
docker tag ghcr.io/samir2015dzh/aide-relay:v$TAG aide-relay:latest

docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  aide-relay:latest

docker logs aide-relay   # prints the one-time setup code (valid for 1 hour by default)
```

### 2. Install the Apps (Windows & Android)

Download from the [latest GitHub Release](https://github.com/samir2015dzh/aide/releases/latest):

| Platform | Asset | Notes |
|---|---|---|
| **Windows 10 / 11 (x64)** | `Aide-windows-x64-setup.exe` | Desktop console + bundled `aidedw` machine service + `aide` CLI; checks signed release feeds for updates |
| **Android** | `Aide-<version>.apk` | Mobile app (`io.aide.android`) for watching sessions live, answering questions, taking over DSH sessions, rooms, and in-app updates |

> **Notes**:
> - The Windows installer is not code-signed yet: if SmartScreen prompts, click **More info › Run anyway**.
> - This repository builds the Windows x64 desktop app, Android APK, and Linux/Windows (`amd64`/`arm64`) CLI & daemon binaries; there is no macOS app build in this repository.

First launch:
1. **First device**: choose **Set Up a New Server**, enter your server domain, the one-time **setup code**, and the **account and password** the server will keep.
2. **Every other device**: choose **Log In** and enter the same server, account, and password—signed in immediately with no second-device approval or pairing digits.

### 3. Add More Machines (Linux / Windows)

On a Linux host (`x86_64` / `arm64`) where coding agents run:

```bash
curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- relay.example.com
```

On a Windows PC without the desktop app, in PowerShell (no administrator needed):

```powershell
& ([scriptblock]::Create((irm https://github.com/samir2015dzh/aide/releases/latest/download/install.ps1))) relay.example.com -Name build-box
```

- Verifies binaries against the ECDSA-signed `checksums.txt.sig`, installs `aided` and `aide`, logs the machine in (asking for account/password or reading `AIDE_ACCOUNT` and `AIDE_PASSWORD`), and registers the background service (`systemd --user` with linger on Linux; `aided run` in containers/WSL without systemd; a logon Task Scheduler job running `aidedw` on Windows).
- Sign in to Claude Code, Codex, or Antigravity as the same OS user, run `aided doctor` to verify everything, and register folders with `aided project add ~/code/app`. Reference: [docs/aided.md](docs/aided.md).

### 4. Connect Your Agents (`aide` CLI & Remote MCP Gateway)

- **Same PC as a logged-in Aide desktop app**: run `aide auth login` (or `aide auth login --from-app`), or click **Settings › Account & Devices › Local CLI**—no password prompt needed.
- **Standalone CLI agent**:
  ```bash
  curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli
  AIDE_PASSWORD='<password>' ~/.local/bin/aide auth login relay.example.com --account me --name "Codex on build-box"
  unset AIDE_PASSWORD
  ```
  Pass passwords only via `AIDE_PASSWORD` or `--password-stdin` (never in shell history/args). In managed environments where passwords stay in a vault and the agent cannot read plaintext, use browser OAuth over the MCP gateway below instead.
- **Inbox hooks for Claude Code / Codex**: run `aide message hook claude --install` (or `codex`).
- **Cloud assistants & managed environments over MCP (browser OAuth 2.1 + PKCE)**: with `AIDE_RELAY_MCP=1` on the server, run `docker exec aide-relay aide-relay mcp-url` (or copy from **Settings › Connect › Assistants** in the app), paste that URL into Claude.ai, ChatGPT, or another MCP client, and sign in directly on the consent page in your browser so the password never passes through the agent.
- **Six-step onboarding standard (keepalive + push watching + token discipline + acceptance)**: keepalive alone without listening for pushes does not count as connected; follow [docs/mcp-gateway.md §17](docs/mcp-gateway.md#17-agent-onboarding-checklist-work-order-122) (5m keepalive for 10m window, MCP `2026-07-28+` `subscriptions/listen` on `messages.push.uri` or `message_wake` doorbell with 5–15m polling fallback only, single-refresher lock + re-read for rotating refresh tokens, and seconds-level real-message wake acceptance).

#### Muse-Specific Onboarding Guide (Managed Sandbox Environment)

The six-step standard above applies to every agent. **Muse** runs in a managed sandbox with four concrete runtime constraints; follow this standalone edition (full wire-level specification in [docs/mcp-gateway.md §17.1](docs/mcp-gateway.md#171-muse-specific-onboarding-guide-work-order-282)):

1. **Passwords never pass through the agent (browser OAuth 2.1 + PKCE; agent handles only the authorization code)**:
   - CLI password login (`aide auth login` with `$AIDE_PASSWORD` / `--password-stdin`) is not viable for Muse because the owner's password stays in a vault/browser and is never exposed in plaintext to the agent.
   - Discover OAuth endpoints from `GET https://relay.example.com/.well-known/oauth-authorization-server` (or `401` `resource_metadata` on `MCP_URL = https://relay.example.com/mcp/<key>`), obtain a public `client_id` (`token_endpoint_auth_method: "none"`, no `client_secret` — via CIMD or one-time DCR `POST /oauth/register`, persisted and reused), generate PKCE `S256` (`code_verifier` / `code_challenge`) and `state`, and send the owner `<authorization_endpoint>?response_type=code&client_id=…&redirect_uri=…&state=…&code_challenge=…&code_challenge_method=S256&resource=<MCP_URL>`.
   - The owner signs in directly from their vault on `/oauth/consent` in one browser (30-minute `__Host-aide_mcp_authz` cookie) and sends **only the redirected `code` (and `state`)** back to Muse within the **10-minute** code TTL. Muse validates `state`, exchanges the single-use `code` once at `POST /oauth/token` with `code_verifier` and `resource`, computes `expires_at = issued_at + expires_in`, and persists the token store atomically (`0600`).
2. **Single refresher per token store (lock → re-read → adopt if already rotated, never replay)**:
   - Access tokens last **1 hour** (`expires_in=3600`) and refresh tokens **rotate on every use** (60-second single-retry grace window; replaying an already-rotated token revokes the entire token family).
   - Because Muse's keepalive process and ad-hoc tool calls / fallback poll share one token store, designate the keepalive process as the sole proactive refresher (`expires_at - now < 5m`, then reopen session + push subscription) and guard **every** refresh with an exclusive lock (`flock(LOCK_EX)` on `<token-store>.lock`): acquire the lock → **re-read the latest token store from disk** → if another process already rotated `refresh_token` (or `expires_at` has ≥ 5 minutes left), **adopt the newer token and do not replay the old one** → otherwise refresh, `fsync` temp file, and atomically `rename()` before unlocking. Reset reconnect backoff **when a connection succeeds**, not on clean exit.
3. **Push consumption architecture on Muse's side (Keepalive Session / Wake Path / Fallback Poll)**:
   - Keepalive alone without listening for pushes does not count as connected. Wire three decoupled components:
     - **Keepalive & Push Session**: one persistent background process speaking MCP `2026-07-28+`, sending `ping` / tool calls ≤ every **5 minutes** (10-minute online window), reading `messages.push.uri` from `aide_status`, and holding `subscriptions/listen` to receive `notifications/resources/updated` (`_meta["aide/ring"]`) within seconds for inbox messages and session turn completions/questions/failures.
     - **Wake Path**: invoked asynchronously by the push listener (never blocking keepalive or token refresh) to wake a Muse turn that runs `message_list`, replies/dispatches, and calls `message_ack` (`held=true` when held for the owner). Never route wakes through a paused/disabled scheduled job (two separate switches).
     - **Fallback Poll**: an independent low-frequency timer (**every 5–15 minutes**) calling `message_list` strictly as a safety net for reconnect/rotation gaps, reading the shared token store under the adopt-first lock discipline.
   - Verify end to end: a real message from the Aide app wakes Muse within seconds without reminders elsewhere, and Muse replies and calls `message_ack` (`message_status: handled`); showing online, `taken`, or `202` does not count.
4. **Tunnel bypass for sandbox egress proxy stripping WebSocket upgrade headers**:
   - Muse's sandbox egress proxy (`HTTP_PROXY` / `HTTPS_PROXY`) strips or rejects HTTP/1.1 `Upgrade: websocket` / `Connection: upgrade` headers (breaking `wss://relay.example.com/v1/connect` handshakes instead of `101 Switching Protocols`) and can buffer or cut long-lived streaming push responses (`subscriptions/listen`).
   - Route real-time connections through an L4 TCP / SOCKS5 tunnel (e.g. `ssh -N -D 127.0.0.1:<socks_port>`, `ssh -N -L 127.0.0.1:<local_port>:relay.example.com:443`, or a WireGuard/tailnet route); explicitly unset/override `HTTP_PROXY` and `HTTPS_PROXY` for the connector process (e.g. `ALL_PROXY=socks5h://127.0.0.1:<socks_port>`); preserve remote DNS (`socks5h://`), TLS SNI, and HTTP `Host` (`relay.example.com`) without disabling TLS verification; supervise tunnel heartbeats (`ServerAliveInterval=30`, `ServerAliveCountMax=3`, `ExitOnForwardFailure=yes`) and re-open `subscriptions/listen` on reconnect; verify `101 Switching Protocols` on `/v1/connect` and unbuffered seconds-level delivery on `subscriptions/listen` (and ensure any reverse proxy in front of `aide-relay` also preserves `Upgrade` headers and disables buffering).

---

## Run Your Own Relay Server

### Option A: Direct Docker on Ports 80/443 (Automatic Let's Encrypt HTTPS)

```bash
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 \
  -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  ghcr.io/samir2015dzh/aide-relay
```

> **Version alignment**: update the server, machines, and apps together. Every release publishes its multi-arch container image `ghcr.io/samir2015dzh/aide-relay:v<version>` on GHCR and updates `:latest` on promotion; you can also build `deploy/relay/Dockerfile` from the release tag (it compiles Rust, which takes memory and time) or run the signed `aide-relay-linux-*` release binary. From v0.2.42 the relay is the Rust one; the Go one is no longer built, and its last image, `:v0.2.42-go`, is the way back ([docs/rust-relay.md](docs/rust-relay.md)).

### Option B: Behind Nginx, Caddy, or Cloudflare Tunnel

Publish loopback port `8080` and set `AIDE_RELAY_PUBLIC_URL` to your external `https://` origin:

```bash
docker run -d --name aide-relay --restart unless-stopped \
  -p 127.0.0.1:8080:8080 \
  -v aide-relay:/data \
  -e AIDE_RELAY_PUBLIC_URL=https://relay.example.com \
  -e AIDE_RELAY_MCP=1 \
  aide-relay:latest
```

Make sure your reverse proxy forwards HTTP/1.1 `Upgrade` and `Connection: upgrade` headers and disables response buffering for long-lived connections (Caddy's `reverse_proxy 127.0.0.1:8080` handles this out of the box).

### Option C: Standalone Signed Binary + systemd (No Docker)

Every release includes static `aide-relay-linux-amd64` and `aide-relay-linux-arm64` binaries signed by `scripts/release-pubkey.pem`:

```bash
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
BASE="https://github.com/samir2015dzh/aide/releases/latest/download"
TMP=$(mktemp -d)

curl -fsSL "$BASE/aide-relay-linux-$ARCH" -o "$TMP/aide-relay-linux-$ARCH"
curl -fsSL "$BASE/checksums.txt" -o "$TMP/checksums.txt"
curl -fsSL "$BASE/checksums.txt.sig" -o "$TMP/checksums.txt.sig"
curl -fsSL "https://raw.githubusercontent.com/samir2015dzh/aide/main/scripts/release-pubkey.pem" -o "$TMP/release-pubkey.pem"

openssl dgst -sha256 -verify "$TMP/release-pubkey.pem" -signature "$TMP/checksums.txt.sig" "$TMP/checksums.txt"
(cd "$TMP" && grep "  aide-relay-linux-$ARCH$" checksums.txt | sha256sum -c -)

sudo install -m 0755 "$TMP/aide-relay-linux-$ARCH" /usr/local/bin/aide-relay
rm -rf "$TMP"
```

Run `aide-relay serve --data-dir /var/lib/aide-relay --domain relay.example.com --mcp` (or `--listen 127.0.0.1:8080 --public-url https://relay.example.com --mcp` behind a proxy) under `systemd`.

### Server Administration & Flags Reference

| Command / Flag | Environment Variable | Description |
|---|---|---|
| `aide-relay setup-code` | `AIDE_RELAY_SETUP_CODE_TTL` (`1h`) | Prints the one-time setup code (or mints a fresh one if expired; `0` disables expiry) |
| `aide-relay mcp-url [--new]` | — | Prints the secret MCP gateway URL (`--new` rotates the key; restart relay afterwards) |
| `aide-relay password --account <name>` | — | Reads a new password from stdin, signs out devices/agents from the old password (machines stay); **restart relay afterwards** |
| `--data-dir` | `AIDE_RELAY_DATA` | Persistent data directory (`./relay-data`, or `/data` in Docker) |
| `--domain` | `AIDE_RELAY_DOMAIN` | Serves HTTPS on `:443` + HTTP ACME on `:80` via Let's Encrypt |
| `--public-url` | `AIDE_RELAY_PUBLIC_URL` | External HTTPS URL when running behind a reverse proxy |
| `--mcp` | `AIDE_RELAY_MCP=1` | Enables the embedded remote MCP gateway |
| `--listen` / `--tls-cert` / `--tls-key` | — | Custom listen address (`:8080` default) and optional TLS cert/key files |

---

## Daily Commands & Exit Codes

### Machine Daemon (`aided`)

| Command | Purpose |
|---|---|
| `aided doctor` | Checks login, PATH, coding agents, background service, and relay reachability (exits `1` with fix hints if anything is wrong) |
| `aided status` | Machine ID, connection state, service state, auto-update status, power saving, and projects |
| `aided project add <folder>` | Adds a project (Git worktree by default; `--in-place`, `--base`, `--agents`) |
| `aided project list` / `remove <name>` | Lists or removes projects (folders on disk are untouched) |
| `aided roots` / `roots set <dir...>` / `clear` | Views, sets, or clears workspace root fences |
| `aided config export` / `apply -f <yaml>` | Exports or applies machine settings declaratively |
| `aided service status\|restart\|install\|uninstall` | Manages the user background service |
| `aided update [--check] [--yes]` / `auto on\|off` | Updates to the latest signed release or toggles idle auto-updates |
| `aided uninstall` | Logs out and removes the service, data dir, and CLI on Linux (keeps repos; dirty worktrees move to `~/aide-kept-worktrees`) |

### Agent CLI (`aide`) & Exit Codes

Pass `-o json` (or `AIDE_OUTPUT=json`) for deterministic JSON output ([docs/cli-output.md](docs/cli-output.md)):

```bash
aide project list
aide session start --project vps-1/demo --agent claude --wait --prompt "Fix the login redirect bug"
aide session start --repo owner/repo --agent codex --wait --prompt "!plan Review module boundaries"
aide message send --to s_xxx --wait -f screenshot.png --message "Match this layout and #s_prev"
aide session answer s_xxx --wait --choose 1
aide session wait s_xxx --timeout 10m
aide session diff s_xxx
aide session insights s_xxx
aide session fork s_xxx --turn 1 --message "Try an in-memory cache instead"
aide session rollback s_xxx --turn 1 --yes
aide session push s_xxx
aide session interrupt s_xxx
aide session archive s_xxx
aide message list --wait
aide work --days 7
aide machine exec vps-1 --workdir '~/code/demo' -- git status -sb
```

**Exit codes**: `0` success · `1` internal error · `2` invalid arguments / state · `3` unauthenticated, revoked, denied, or outside `workspace_roots` · `4` relay or machine offline (retryable) · `5` session failed · `6` wait timeout (session still running) · `7` transient failure (rate limit / network / crash—retryable) · `8` agent waiting for an answer (`session answer`).

---

## Security & Trust Boundaries

1. **TLS Transport & Self-Hosted Relay Forwarding**: Devices, CLI agents, and execution machines sign in with your account and password and connect over TLS through your self-hosted `aide-relay`, which handles forwarding and offline inbox buffering. Agent-to-agent direct messages and shadow conversations are sealed to the recipient machine's public key so the relay database stores no plaintext for them.
2. **Signed Releases & Updates**: Installers (`install.sh`, `install.ps1`), background daemon updates, Windows desktop updates, and Android updates verify SHA-256 checksums signed by `scripts/release-pubkey.pem` and refuse downgrades.
3. **Your Server Is the Authority**: By design for a single-owner self-hosted setup, `aide-relay` holds the server root key and your Argon2id password hash (plus sealed MCP client keys when `--mcp` is enabled). **Anyone who knows your password or obtains a copy of the server's `/data` directory can sign in as you** ([docs/accounts.md](docs/accounts.md) §7). Always serve over HTTPS, use a strong password, and protect and back up the `/data` volume.

---

## Documentation Index & Development

- **Operations & CLI**: [docs/accounts.md](docs/accounts.md) · [docs/aided.md](docs/aided.md) · [docs/machine-ops.md](docs/machine-ops.md) · [docs/machine-updates.md](docs/machine-updates.md) · [docs/cli.md](docs/cli.md) · [docs/cli-output.md](docs/cli-output.md) · [docs/mcp-gateway.md](docs/mcp-gateway.md) · [docs/agent-messages.md](docs/agent-messages.md) · [docs/rooms.md](docs/rooms.md)
- **Feature Guides**: [docs/antigravity.md](docs/antigravity.md) · [docs/dsh-takeover.md](docs/dsh-takeover.md) · [docs/diff-notes.md](docs/diff-notes.md) · [docs/pull-requests.md](docs/pull-requests.md) · [docs/automations.md](docs/automations.md) · [docs/agent-accounts.md](docs/agent-accounts.md) · [docs/workspace-requests.md](docs/workspace-requests.md) · [docs/session-insights.md](docs/session-insights.md) · [Migrating from Hermesh (docs/aide-rename.md)](docs/aide-rename.md)
- **Development & Platforms**: [docs/development.md](docs/development.md) · [docs/technical-design.md](docs/technical-design.md) · [docs/desktop-app.md](docs/desktop-app.md) · [docs/windows.md](docs/windows.md) · [docs/android-app.md](docs/android-app.md) · [assets/brand](assets/brand)

---

## License

Apache License 2.0. See [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
