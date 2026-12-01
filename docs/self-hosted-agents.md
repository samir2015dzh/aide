# Self-hosted personal agents: Hermes, OpenClaw, Octop (工单 #231)

Agents that run on the owner's own machines and connect to Aide as personal
agents. This page says, for each, what has been checked against Aide and what
has not: **a platform is listed as supported only once the whole chain has
been tested end to end** (connect, roster, keepalive, inbox wake, messages,
work handed to it and its reply, latency). Until then its status says what is
verified and what blocks the rest.

Checked on 2026-12-01 against a relay built from this repository (MCP gateway
on). Versions move fast: check the project's own release before following
this page.

| Platform | Version checked | Status |
|---|---|---|
| Hermes ([NousResearch/hermes-agent](https://github.com/NousResearch/hermes-agent)) | v0.23.5 (stable tag, 2026-11-27) | Gateway side verified (its OAuth sign-in through to a token, tools listed). End-to-end test pending: needs a model key and a running instance. |
| OpenClaw ([openclaw/openclaw](https://github.com/openclaw/openclaw), npm `openclaw`) | 2026.11.13 | Installs and runs; gateway accepts its client registration. End-to-end test pending: needs a model key. |
| Octop | — | Not locked: several projects go by the name. Tested once the coordinator names which. |

## What every agent needs (all three)

Aide's onboarding checklist ([mcp-gateway.md §17](mcp-gateway.md)) holds for
each:

1. **Keepalive.** Send Aide a request at least every 5 minutes: an MCP
   `ping` or any tool call (or any `aide` command for a CLI agent). Each keeps
   it online for 10 minutes. (Before 工单 #231 a ping didn't count, only tool
   calls: an agent that only pinged went offline.)
2. **Inbox watching**, the first its platform can do: a webhook doorbell
   (`message_wake` / `aide message wake`), else its own scheduler calling
   `message_list`, else an external poll hook.
3. **Acceptance:** a real message from the Aide app, picked up and answered
   with no reminder over another channel.

A doorbell needs an HTTPS endpoint Aide's relay can reach: a public address,
or one on the owner's tailnet (100.64.0.0/10). An agent's own HTTP port is put
behind HTTPS with `tailscale serve` or a reverse proxy.

## Hermes

- **Install:** its official installer, Docker, Nix or desktop app. The
  `hermes-agent` package on PyPI is outdated, and the npm package of that name
  is an unofficial bridge: use neither.
- **Connect over MCP:** in `~/.hermes/config.yaml`,

  ```yaml
  mcp_servers:
    aide:
      url: "https://<relay>/mcp/<key>"
      auth: oauth
      keepalive_interval: 180   # its ping: counts as keepalive since 工单 #231
  ```

  It signs in with its published client metadata; on a machine without a
  browser, paste the redirect URL back into Hermes (Aide's code lasts 10
  minutes). It can also use the `aide` CLI through its terminal tool, which
  needs no OAuth.
- **Wake:** first choice its webhook gateway (`POST /webhooks/<route>`). Its
  routes check Standard Webhooks signatures, so give the route's secret with
  the request:

  ```bash
  aide message wake --url https://<host>/webhooks/<route> \
    --authorization-file <file with the Authorization value, if any> \
    --signing-secret-file <file with the route's whsec_… secret>
  ```

  The relay then signs every ring, the first check too, with that secret.
  (Without it the first check fails: Hermes answers 404 to a bad signature.)
  Use the route's `filters` so the check ring (`"type": "aide.check"`) does
  not start a model run. Else: its built-in cron calling `message_list`.
- **Needs:** a model provider (Nous Portal, OpenRouter, an OpenAI-compatible
  endpoint, …).

## OpenClaw

- **Install:** npm `openclaw`; Node 24.16 or later.
- **Connect over MCP:** set the transport: OpenClaw's default is SSE, which
  Aide doesn't serve.

  ```bash
  openclaw mcp set aide '{"url":"https://<relay>/mcp/<key>","transport":"streamable-http","auth":"oauth"}'
  openclaw mcp login aide
  ```

  Its MCP servers are used within the agent's turns, not held open: keepalive
  is its scheduled jobs calling Aide (or the `aide` CLI through its exec tool).
- **Wake:** first choice `POST /hooks/wake` (`hooks.enabled`, `hooks.token`):
  it takes any JSON with a `text` field, which every Aide ring has.

  ```bash
  printf 'Bearer %s' "$HOOK_TOKEN" > ~/.aide-doorbell-key
  aide message wake --url https://<host>/hooks/wake --authorization-file ~/.aide-doorbell-key
  ```

  Its gateway listens on loopback: put HTTPS in front of it. Else: its
  automations calling `aide message list`.
- **Needs:** a model provider.

## Octop

Not locked yet: "Octop" names more than one project (the main candidate is
TencentCloud/Octop, PyPI `octop`). What is known of that candidate, not yet
tested end to end:

- Its custom MCP sign-in works only with a public HTTPS MCP address: with a
  relay on the LAN or a tailnet, it reaches Aide through the `aide` CLI in its
  local shell (its command guard may need `aide` allowed).
- It has no general inbound webhook: wake by its cron calling
  `aide message list` (which keeps it online too).

## Still to test (each platform)

From a clean install, following this page: connect and sign in; shown in the
roster; online held by keepalive; woken by its doorbell or scheduler; a
message received and answered; work handed to it by the owner and its reply;
latency from send to reply. Each needs a model key for the platform and a
machine of the owner's that the relay can reach.
