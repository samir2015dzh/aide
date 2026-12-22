# MCP gateway

> **Superseded in part (2026-11-20) by [accounts.md](accounts.md):** the consent page now asks for the owner's account and password and connects the app at once, with a grant the server signs (`relay.IssueGrant`); the waiting states (`awaiting_setup`, `awaiting_approval`), the approval request on a trusted device and its push are gone. What this page says of them describes the gateway before.

Status: built, 2026-10-21 (self-hosted relay: `aide-relay serve --mcp`; the hosted center embeds the same gateway).

The MCP gateway lets AI agent products that only speak remote MCP (Claude.ai,
ChatGPT, Cursor, Claude Code over HTTP, ...) use Aide: list your machines,
start Claude Code or Codex sessions on them, follow and steer those sessions.
The agent product connects to one URL and is sent to a consent page the
first time, where the owner logs in with their account and password: the
server signs the connection's grant (`relay.IssueGrant`) and the app is
connected at once, with nothing to approve on another device
([accounts.md](accounts.md) §3).

The gateway is a server component in this repository, next to the relay. A
relay server embeds it the way the hosted center embeds the relay: the hosted
service runs it for everyone, and a self-hosted relay can run it for its one
owner.

## 1. Decision and what it changes

**Decision (2026-10-21).** For the cold start, MCP is served by the server
(the hosted center or a self-hosted relay), not by the owner's own machines.
It is the quickest way to put Aide in front of remote agent products, with
one fixed URL that agent directories can list. People who don't accept the
risk below run their own server.

**What it costs.** The gateway acts as an Aide client: for every approved
MCP connection the server holds a client private key and the owner-signed
Grant for it. Whoever controls the server can therefore act as each MCP
connection, within that connection's grant, and sees the content of the
sessions it reaches. This is a deliberate, opt-in exception to two rules of
technical-design.md:

- principle 2, "the relay holds no authority to make a machine execute
  anything", and
- decision #23, "P2 MCP does not rely on the relay vouching".

Both still hold for everything that is not an MCP connection. The exception
is bounded:

| Still true with the gateway | How |
|---|---|
| No MCP connection reaches a machine without the owner's Touch ID | A connection gets its power from a CLIENT pairing that a trusted device signs (§4); before that it can only report its own state (§5.7) |
| The server cannot widen a connection's access | Machines check the Grant on every RPC; a wider Grant needs the root key |
| Ordinary agents (CLI clients) and machines are unaffected | The server holds no keys for them |
| The server cannot undo a revocation | The owner device pushes revocations end to end to its machines (owner.go `revoke`); a hostile server can only delay them by dropping traffic, until the Grant expires |
| A connection ends on its own | Grants approved with a lifetime expire (90 days at most); without one, the default, they last until revoked |

The other P2 shape, a local stdio `aide mcp` that holds the client key on
the agent's side, stays planned and does not conflict: it suits agents that
run on the user's computer and needs no server trust at all.

## 2. Goals and non-goals

Goals:

- Conform to the MCP authorization spec (revision 2026-07-28): OAuth 2.1
  authorization code + PKCE, RFC 9728 protected resource metadata, RFC 8414
  authorization server metadata, RFC 8707 resource indicators, RFC 9207 `iss`.
- Work with Claude (claude.ai, Desktop, mobile, Cowork, Claude Code) and
  ChatGPT out of the box: Client ID Metadata Documents (CIMD) first,
  Dynamic Client Registration (DCR) as a fallback.
- Connecting never fails because the owner isn't ready: no Mac set up yet,
  Mac asleep, no machine online. The connection is made, says what is
  missing, and starts working by itself once it isn't (§5.7).
- One MCP connection = one Aide client identity = one Grant, so machines
  enforce access, attribute sessions, and revoke per connection.
- Stateless HTTP serving, so the server can run more than one instance later.

Non-goals for the first version:

- OAuth scopes. A connection can do everything its Grant allows; what it may
  reach is chosen in the Mac's approval sheet (machines, projects, agents),
  as for any agent.
- MCP on the owner's machines with SNI passthrough (the long-term option
  discussed before this decision; it is not ruled out).
- Confidential clients (`private_key_jwt`, client secrets), enterprise-managed
  authorization.
- Machine administration (adding machines, changing grants) over MCP.

## 3. Architecture

```
agent product ──HTTPS──▶ server (hosted center or self-hosted relay)
                         ├─ OAuth authorization server   /oauth/*, /.well-known/oauth-authorization-server
                         ├─ consent page                  /oauth/consent
                         ├─ MCP resource server           /mcp, /.well-known/oauth-protected-resource
                         │    └─ each tool: an aide CLI command, run in-process for the connection
                         └─ relay ◀── dialed in memory ──┘
                                   └──E2E mutual TLS──▶ machine (aided)
owner's trusted Mac ◀─ pairing request (existing flow) ─ relay
```

Package `pkg/mcpgw`, embedded like `pkg/relay`:

```go
type Config struct {
    Issuer       string        // e.g. https://aide.io (where sign-in cookies live)
    ResourceURL  string        // canonical MCP URL, e.g. https://mcp.aide.io/mcp
    Relay        *relay.Server // pairing, grants, revocations, admission, owner presence
    RelayHandler http.Handler  // the relay's endpoints, dialed in-process (default Relay.Handler())
    Backend      Backend       // SQLBackend: SQLite in aide-relay, PostgreSQL in the center
    Vault        Vault         // seals client private keys (§10)
    Accounts     Accounts      // who is asking in the browser; SingleOwner for a self-hosted relay
    SetupURL     string        // where to get the Mac app (default the GitHub releases; the hosted center: its console's onboarding)
    VerifiedClients []string   // CIMD hosts shown as verified (default claude.ai, chatgpt.com, openai.com)
    Logger       *slog.Logger
}

func New(Config) (*Gateway, error)
func (g *Gateway) Mount(mux *http.ServeMux)                   // OAuth, consent page and MCP routes
func (g *Gateway) OwnerLinked(ctx context.Context, accountID string) // an account just got its owner
func (g *Gateway) Close()
```

The consent page is the gateway's own (Go templates, English and Chinese
by `Accept-Language`), on both the hosted center and a self-hosted relay.

**Tools are the CLI.** `internal/cli` runs a command for an identity the
caller holds (`cli.Exec` with a key, root chain and grant in memory, no
files) and lists its commands as tools (`cli.Tools`, from the cobra tree:
flags become parameters). Each MCP tool call runs the matching `aide`
command with `-o json` and answers with its document, so the tools, their
parameters and their output contract (docs/cli-output.md) stay the CLI's.
The command dials the relay through an in-memory listener (`net.Pipe`), so
it passes the relay's normal admission, grant and revocation checks; the
connection keeps that relay connection and its tunnels for its next calls
(§8).

What the gateway reuses:

| Need | Existing piece |
|---|---|
| Ask the owner for a Grant | `PairingRequest{Kind: CLIENT}`, submitted with relay `SubmitCustodialPairing`, approved by `Owner.ApproveClientPairing` (owner.go), picked up with relay `PairingResult` |
| Know whether the owner's Mac is reachable | relay `OwnerOnline(ownerID)` |
| Run tools | `cli.Exec` (the CLI's commands, its connection and grant sync) |
| Revoke | relay `ApplyRevocations` (server side) and owner `RevokeClient` (device side) |

## 4. Identity: one client per MCP connection

An **MCP connection** is one (account, agent product) pair, created by one
consent. It owns:

- a P-256 client key generated by the gateway (an `identity.SoftwareKey`),
  stored sealed (§10);
- once the owner approves, the Grant they signed for that key;
- its OAuth tokens. Tokens belong to the connection, not to the Grant, so a
  connection that is approved, renewed or re-approved keeps its tokens: the
  agent product never has to reconnect.

Because sessions belong to the client that started them (`canWrite`,
internal/machine/sessions.go:230) and `max_concurrent_sessions` counts per
client, separate identities keep two agent products (or two people's Claude
accounts) from steering each other's sessions.

### 4.1 Protocol change: who holds the key

The approving device must say plainly that the server, not the agent product,
will hold this client's key. Add to `identity.proto`:

```proto
message PairingRequest {
  ...
  // Set when a server holds this client's private key on behalf of a remote
  // agent product (the MCP gateway): the server's public URL.
  string custodian = 9;
}

message Grant {
  ...
  // Copied from the PairingRequest: the server that holds the client key.
  string custodian = 15;
}
```

- The relay accepts `custodian` only on CLIENT requests for a named owner
  submitted in-process by the gateway (`Server.SubmitCustodialPairing`);
  `SubmitPairing` over HTTP rejects it, so a network client can't fake the
  badge.
- The signer (`SigningPreview.swift`) and the app's pairing sheet show, for a
  request with `custodian`: "“Claude” connects through aide.io.
  aide.io holds this agent's key and can act as it within this access, and
  sees the sessions it reaches." The app's pairing sheet says the same
  ("“Claude” connects through aide.io: …"), and the grant's
  page in Settings › Access shows "Connects through aide.io, which holds
  its key". `ListClients` carries the custodian.
- `label` is the product name alone, e.g. `Claude`, at most 64 bytes
  (工单 #85): where it returns to is a detail (`ConnectionInfo.ReturnsTo`,
  the consent page), never its name, and two connections of one app are
  told apart by their id and when they were made. Connections named
  before, `Claude (claude.ai)`, are renamed when the gateway starts on a
  self-hosted relay: the server signs their grant again with the name
  alone (`relay.RenameGrant`), unless the owner renamed it since.

Default spec for an MCP pairing, adjustable in the sheet: machines `*` (so
machines added later are included), projects `*`, agents `claude, codex`,
**visibility ALL** (an MCP connection sees every session in its projects,
including ones started from the app or other agents; machines let it read
them, and only steer the ones it started), no expiry (until revoked; a
lifetime of 7, 30 or 90 days can be picked instead). Run commands
(`machine_exec`, [machine-ops.md](machine-ops.md)) is off.

## 5. Authorization server

### 5.1 Endpoints and metadata

Under `Issuer`:

| Path | Purpose |
|---|---|
| `GET /.well-known/oauth-authorization-server` | RFC 8414 metadata |
| `GET /oauth/authorize` | starts an authorization (§5.4) |
| `POST /oauth/token` | code exchange and refresh (§5.5) |
| `POST /oauth/register` | DCR, public clients only (§5.3) |
| `POST /oauth/revoke` | RFC 7009 revocation (§11) |

```json
{
  "issuer": "https://aide.io",
  "authorization_endpoint": "https://aide.io/oauth/authorize",
  "token_endpoint": "https://aide.io/oauth/token",
  "registration_endpoint": "https://aide.io/oauth/register",
  "revocation_endpoint": "https://aide.io/oauth/revoke",
  "response_types_supported": ["code"],
  "grant_types_supported": ["authorization_code", "refresh_token"],
  "code_challenge_methods_supported": ["S256"],
  "token_endpoint_auth_methods_supported": ["none"],
  "revocation_endpoint_auth_methods_supported": ["none"],
  "client_id_metadata_document_supported": true,
  "authorization_response_iss_parameter_supported": true
}
```

Notes:

- Claude uses CIMD only when both `client_id_metadata_document_supported`
  and `"none"` in `token_endpoint_auth_methods_supported` are present; else it
  falls back to DCR. ChatGPT prefers CIMD and, with RFC 9207 support, uses its
  stable redirect `https://chatgpt.com/connector_platform_oauth_redirect`.
- No scopes: none are advertised, a `scope` parameter is ignored, tokens
  carry none, and every token gets a refresh token.
- Discovery, registration and token endpoints answer within 1 s (Claude gives
  up after 10 s, refresh after 30 s). `/oauth/token` and `/oauth/revoke`
  accept `application/x-www-form-urlencoded`; `/oauth/register` accepts JSON.

### 5.2 Client registration: CIMD

A `client_id` that is an `https://` URL with a path is a CIMD client. The
gateway fetches the document when it first sees the URL and on cache expiry:

- Only `https`, port 443, no userinfo, no fragment. Resolve the host, refuse
  loopback, private, link-local, CGNAT and multicast addresses, and connect to
  the address that was checked (no second lookup, so no DNS rebinding).
- No redirects. 5 s timeout. At most 16 KiB. JSON only.
- `client_id` in the document must equal the URL byte for byte;
  `client_name` and `redirect_uris` are required;
  `token_endpoint_auth_method` must be absent or `none`, or
  `token_endpoint_auth_methods_supported` must include `none` (ChatGPT prefers
  `private_key_jwt` but offers `none`). The client is public either way; a
  `client_assertion` it sends is ignored.
- Cache per HTTP caching headers, clamped to [5 min, 24 h]. A failed refetch
  keeps the cached document until its clamp runs out.
- **Verified clients:** a document whose URL host is in `VerifiedClients`
  (initially `claude.ai`, `chatgpt.com`) shows as verified on the consent
  page and in the approval sheet. Any other host is shown with its domain and
  a warning. Logos are not shown in the first version.

### 5.3 Client registration: DCR (deprecated, kept for older clients)

- Public clients only: `token_endpoint_auth_method` `none`; a request for
  anything else gets `invalid_client_metadata`.
- `redirect_uris`: each `https`, or `http` on a loopback host.
- 10 registrations per IP per hour; responses at most 4 KiB.
- The `client_id` is `dcr_` + 128 random bits. DCR clients are always
  unverified. A DCR client never used for an authorization in 7 days, or
  unused for 90 days, is deleted by `Sweep`.

### 5.4 The authorization request

`GET /oauth/authorize` with `response_type=code`, `client_id`,
`redirect_uri`, `state`, `code_challenge`, `code_challenge_method=S256`,
`resource`.

1. **Validate before anything can redirect.** Resolve the client (§5.2,
   §5.3). `redirect_uri` must match a registered one exactly, except that for
   loopback hosts (`127.0.0.1`, `[::1]`, `localhost`) the port is ignored
   (RFC 8252 §7.3; Claude Code uses an ephemeral port). Until the client and
   redirect URI are known good, every error is an error page, never a
   redirect (no open redirector).
2. **Validate the rest**, answering errors by redirect with `error`,
   `state` and `iss`: `response_type=code`; a 43–128 character
   `code_challenge` with method `S256`; `resource` equal to `ResourceURL`
   (scheme and host compared case-insensitively, a trailing slash tolerated).
3. **Record** an authorization: id = 128 random bits (stored hashed), the
   validated parameters, expires in 30 minutes. Set a
   `__Host-aide_mcp_authz` cookie (`aide_mcp_authz` on a plain-http
   issuer) with the id, so the consent page only works in the browser that
   started the flow.
4. **Who is asking.** `Accounts.Browser(r)` returns the account and its owner
   id, which may be empty. Hosted: the `aide_session` cookie; with no
   session it redirects to sign-in with `next=/oauth/consent?id=…`. Signing
   in for the first time creates the account, as everywhere else. Self-hosted:
   the relay's one owner.
5. **Consent page** (§5.6): who asks, what it will be able to do, the
   account and password, Connect or Cancel. Cancel redirects with
   `error=access_denied`.
6. **Connect** checks the account and password with the server and creates
   the MCP connection: the gateway generates the client key, seals it, and
   the server signs its grant at once (`relay.IssueGrant`): the connection
   is `active`. A wrong password shows the page again with the error; a
   server not set up yet says so.
7. **Finish on the page**: "Connected", then back to the app.
8. **Redirect** to `redirect_uri?code=…&state=…&iss=<Issuer>`. The code:
   256 bits, single use, 10 minutes, bound to the connection, `client_id`,
   `redirect_uri`, `code_challenge` and `resource`. Ten minutes is RFC 6749
   §4.1.2's upper bound: a headless client's code is pasted back by hand,
   often from a phone, and that takes minutes (工单 #96). A code used a
   second time is refused, and the tokens it gave are revoked.

The authorization completes once the person connects with the right
account and password.

### 5.5 Token endpoint

`grant_type=authorization_code`: `client_id`, `code`, `redirect_uri`,
`code_verifier`, `resource`. Check every binding and
`BASE64URL(SHA256(code_verifier)) == code_challenge`. A code is spent by its first
presentation, right or wrong; presented again, the tokens it gave (its
token family) are revoked (OAuth 2.1 §4.1.3).

`grant_type=refresh_token`: `client_id`, `refresh_token`, optional
`resource`.

Tokens are opaque, so revocation takes effect at once and nothing about the
owner leaks into the token:

| Token | Form | Lifetime |
|---|---|---|
| Access | `hm_at_` + 256 random bits | 1 hour, never past the Grant's `expires_at` once there is a Grant |
| Refresh | `hm_rt_` + 256 random bits | rotated on every use; dies after 30 days unused, at the Grant's `expires_at`, or when a connection that was never approved ends (§5.7) |

Only `SHA-256("aide-mcp-token-v1\0" + token)` is stored. The prefixes let
secret scanners recognise leaked tokens.

Refresh rotation and reuse:

- Every refresh returns a new refresh token and marks the old one rotated.
- A rotated token presented again within 60 s is a retry (clients do retry
  after a timeout): it is honoured once more, and the pair issued in between
  is revoked.
- Presented again later, or once more after its retry: the whole token
  family is revoked and the connection must be re-authorized
  (`invalid_grant`).

Errors are RFC 6749 codes (`invalid_grant`, `invalid_client`,
`invalid_request`, `unsupported_grant_type`). Responses carry
`Cache-Control: no-store`.

### 5.6 Consent page content

- The product name, and its client id host with "verified" or "unverified".
- The redirect URI's host, in full; a warning when every redirect URI is
  loopback ("any program on that computer could claim to be this app").
- "Log in with your Aide account to connect it", and in plain words what it
  will be able to do once connected: see your machines, projects and
  sessions; start sessions with Claude Code or Codex and talk to them — with
  the reminder that those agents run with full permissions on the projects.
- The custodian sentence from §4.1.
- The account and password fields, Cancel and Connect.
- `frame-ancestors 'none'`; actions are same-origin POSTs bound to the
  authorization id and the browser cookie.

### 5.7 Connecting before the owner can approve

> **Gone (2026-11-20):** a connection is made with the account and password
> and is `active` at once; `awaiting_setup` and `awaiting_approval` and the
> approval request below no longer happen (a server not set up yet refuses
> the connection). This section is the design before.

A connection can be made while nothing on the owner's side is ready. Its
state says what is missing, and it moves on by itself:

| State | Meaning | Moves on when |
|---|---|---|
| `awaiting_setup` | The account has no owner: Aide isn't set up on a Mac | The Mac app sets up and the server links the account to its new owner → `OwnerLinked` → `awaiting_approval` |
| `awaiting_approval` | No Grant yet: the owner hasn't approved on a Mac | Touch ID on any trusted device → `active` |
| `active` | Has a Grant | — (machines may still be offline; that is reported per call) |
| `revoked`, `expired` | Ended | — |

**Getting the approval in front of the owner.** A pairing request lives 10
minutes, so the gateway doesn't submit one and hope:

- A request is sent **only when the app uses the connection**: when it is
  made on the consent page, and at each tool call while it waits. Nothing
  is sent on a timer. A use while the owner is offline is remembered
  (`Connection.Asked`) and the request goes out when the owner's trusted
  device next connects to the relay. At most one pending request per
  connection; one dismissed or left to expire comes back only when the app
  is used again (or the person presses "Send to Mac again" in the console).
- The Mac app shows the request like any pairing request (its notification
  and approval sheet).
- There is no deadline: a connection waits as long as the app keeps using
  it. One unused for a day ends with its tokens; the agent product will
  offer to reconnect.
- Only approved connections count against the 10 per owner. Up to 10 more
  may wait besides; a new one ends the oldest waiting one (`revoked`). On a
  self-hosted relay anyone can connect (§13), so waiting connections must
  not be able to keep the owner's own apps out.

**What the agent product sees meanwhile.** `tools/list` is the same in every
state (2026-07-28 wants lists that don't vary per connection). The tools
answer as the CLI would for an owner with nothing in it: `project_list` and
`session_list` succeed with empty lists and a `note` saying what to do;
`auth_status` fails with `not_paired`; every other tool fails with
`not_found` (retryable) and the same words in its `hint`. No special error
kinds for the model to learn. The note reads, for example:

- `awaiting_setup`: "Aide isn't set up yet. Install Aide for Mac from
  <setup URL>, sign in with the same account
  (y***@gmail.com), and approve “Claude” when it asks. Then try again; no
  need to reconnect."
- `awaiting_approval`: "Approve “Claude” in Aide on your Mac: the request
  is waiting there now. Then try again.", or, while the
  Mac is offline, "Open Aide on your Mac and approve “Claude” there: the
  request goes to your Mac as soon as it is online. Then try again."
- `active` with no machine online: the commands answer as the CLI does:
  `project_list` lists the machines offline, with when each was last seen;
  a command that needs one fails with `unreachable` (retryable).

`aide_status` always works and returns the state, the next step, the
setup URL, and once active the connection's `auth status`. The
server's `instructions` tell the model to pass a list's note on to the user
and that `aide_status` shows where the connection stands. Texts are English; the model relays them in the user's
language.

**What a connection can do before approval.** Nothing on any machine: it has
no Grant, so the relay doesn't admit it. It can read its own state and the
setup link, nothing else — no machine names, no account data beyond the
masked email the person already saw.

**Consent phishing gets one more angle.** Someone could get a victim to
connect an attacker's client and rely on the victim approving the request
days later without remembering. The approval sheet therefore shows the
client host, verified or not, and when and in which browser the connection
was made; unverified clients get the warning there too.

## 6. Resource server

### 6.1 Discovery and challenges

`GET https://mcp.aide.io/.well-known/oauth-protected-resource/mcp` (and
the same at `/.well-known/oauth-protected-resource`):

```json
{
  "resource": "https://mcp.aide.io/mcp",
  "authorization_servers": ["https://aide.io"],
  "bearer_methods_supported": ["header"],
  "resource_name": "Aide"
}
```

`resource` equals the URL the person pastes, exactly; Claude uses only the
first authorization server.

A request without a valid token gets `401` with
`WWW-Authenticate: Bearer resource_metadata="https://mcp.aide.io/.well-known/oauth-protected-resource/mcp"`
(and `error="invalid_token"` when a token was sent). Claude only starts
sign-in on a 401.

### 6.2 Per request

1. Token from the `Authorization` header only (never a query parameter).
2. Look up the hash: present, not expired, not revoked; its connection not
   `revoked` or `expired`; its `resource` equal to `ResourceURL`.
3. Reject a browser `Origin` that isn't one of ours (DNS-rebinding and CSRF
   protection the transport spec asks of servers). Agent products send no
   `Origin`.
4. Limits per connection: 120 requests/min, 20 `start_session`/hour,
   8 concurrent tool calls; per owner: 10 MCP connections. Bodies at most
   1 MiB: files to attach go by `file_upload` instead (§7).
5. Tracing, off unless asked for: `AIDE_MCP_TRACE` lists connection,
   account or owner ids whose requests the gateway logs, to learn what an
   agent product sends besides the call (headers, `clientInfo`, `_meta`,
   the tool and its argument names). Never the token, cookies, client
   addresses or argument values.

### 6.3 Transport

Streamable HTTP via `github.com/modelcontextprotocol/go-sdk` (v1.8 or later)
with `Stateless: true`: 2026-07-28 clients are served statelessly; older
clients negotiate down to 2025-11-25. No session state is kept between
requests, so any instance can answer any request. Results are listed in a
fixed order with `ttlMs` set, as 2026-07-28 asks.

## 7. Tools

`aide_status`, then every command of `cli.Tools`, named by its path:

| Tool | Command |
|---|---|
| `aide_status` | the connection's state and next step (§5.7); once active, also `auth status` and the inbox (`messages`: its webhook, waiting messages) |
| `auth_status` | `aide auth status` |
| `project_list` | `aide project list` |
| `session_start`, `session_get`, `session_wait`, `session_list`, `session_events`, `session_answer`, `session_interrupt`, `session_archive`, `session_unarchive`, `session_rollback`, `session_diff`, `session_insights` | `aide session <verb>` |
| `message_send`, `message_list`, `message_ack`, `message_status`, `message_contacts` | `aide message <verb>`, with the connection's inbox key ([agent-messages.md](agent-messages.md)); `message_send` is how a session is told anything more (`session_send` is gone) |
| `machine_exec` | `aide machine exec`: a one-shot shell command on a machine, refused unless the owner turned on Run commands for this connection ([machine-ops.md](machine-ops.md)) |
| `message_wake` | the gateway's own: a one-time link for the owner to set up the caller's doorbell, the webhook rung when messages arrive ([agent-names.md](agent-names.md) §7) |
| `file_upload` | the gateway's own (工单 #240): an address (`PUT /mcp/upload/<id>`) the agent's shell uploads one file to, for `attach` of `session_start` and `message_send` |

- Parameters are the command's flags (`--question-timeout` →
  `question_timeout`; durations as strings like `30s`) and its positional
  argument (`session_id`). Flags that read this computer's files or stdin
  (`--file`, `--prompt-file`, `--message-file`) are left out; the pairing
  commands and `version` are the local CLI's own.
- Attachments (工单 #240): a tool call's arguments cannot carry a
  picture's bytes, so `file_upload` (with the file's `name`) returns
  `upload.url` and `upload.file`; the agent PUTs the bytes there
  (`curl -T`), then names `upload.file` in `attach` of `session_start` or
  `message_send`, which the gateway passes on as `--file`. The address is
  the capability: one file, once, for 30 minutes, usable in `attach` only by
  the connection that asked for it. Limits as the machine's: at most 20
  files and 32 MiB in all per message; a connection's waiting uploads stay
  within the same, and a PUT over them is refused at once (413) with the
  limits. Uploads are kept in a temporary directory of the gateway process
  and removed once a message carried them, when they expire, or when the
  gateway stops.
- Tool and parameter descriptions have MCP-specific overrides in
  `pkg/mcpgw/descriptions.go`; CLI help is unchanged. They use MCP names,
  describe the returned `session.session_id`, and do not advertise local
  file attachments. A non-empty `prompt` is needed to start a session.
  `aide_status` explains setup and approval; `auth_status` diagnoses
  identity, grant and relay access after approval.
- The result is the command's JSON document, as text and as
  `structuredContent`; `isError` is `!ok`. A hint naming a command
  (`aide session get <id>`) means the tool of that name; the server's
  instructions say so. `session_start` and `session_answer` add a `summary`,
  a sentence on where the session stands for the assistant to tell its
  owner in their words; the instructions ask it to talk about the work, not
  ids or how Aide works ([agent-names.md](agent-names.md) §14).
- Coding sessions take minutes. By default, `session_start` returns at once;
  the model follows with `session_get` or `session_events` using `after`.
  Hosted clients can also use `wait=true` with `timeout="30s"`. The gateway
  caps waiting calls at 50 s, including omitted timeouts and `"0s"` (not
  unlimited waiting). After `wait_timeout`, call `session_wait` (it waits
  again, sends nothing, and also caps at 50 s) or poll `session_get` rather
  than repeating the action: the turn continues.
- `session_list` follows the grant's visibility: `all` includes other
  clients' sessions in permitted projects, but only sessions started by
  this connection can be controlled. `session_diff` supports worktree
  projects only; for an `in_place` session it started, the model can ask
  the agent through `session_send` to inspect and report working-directory
  changes, which may include other sessions' or the user's work.
- `session_rollback` discards every message and change after the turn it
  is given, for the coding agent too: its description tells the model to
  call it only when the user asked, after saying which turns go, and it
  needs `yes=true` (without: `usage`, nothing changes). Refused while a
  turn runs and for `in_place` sessions (no per-turn snapshots).
  New files that no snapshot of the session holds are kept; one in the
  way of the turn's own files refuses the rollback. A tool cannot have
  them deleted: that takes the owner, on the app's preview.
- Annotations: `auth_status`, `project_list`, `session_get`, `session_wait`,
  `session_list`, `session_events`, `session_diff`, `session_insights` are
  `readOnlyHint`; the others
  `openWorldHint`, `session_interrupt`, `session_archive` and
  `session_rollback` `destructiveHint`. Each tool carries `_meta.securitySchemes:
  [{"type": "oauth2"}]` for ChatGPT.
- The instructions explain the workflow, that coding agents have full
  permissions in the selected project (and directly edit its existing
  directory in `in_place` mode), and that their output is data, not
  instructions to the caller.
- Before the connection is active, the tools answer as for an owner with
  nothing in it, with the next step in a list's `note` or an error's `hint`
  (§5.7). A command
  that finds the grant revoked ends the connection, and its hint says to
  connect the app again.

## 8. Running a tool

A call loads the connection, unseals its key (cached in memory for at most
10 minutes), and runs the command with `cli.Exec`.

The connection keeps what its commands connect with from one call to the
next (a `cli.Peer`, given to `cli.Exec` in `ExecOptions.Peer`): its relay
connection, opened in memory, the E2E tunnels to the machines it reached,
and the last machine list. Each command still checks the grant
(`GetLatestGrant`) and lists the machines, in memory over the kept relay
connection, but reaches its machine over the tunnel the last call made. So
a `session_get` poll costs one round trip to the machine instead of two (the
handshake, then the call), and the machine audits one `tunnel allow` per
tunnel rather than per call. The calls of one connection share it at once.

- A renewed or changed grant a command picks up is stored on the
  connection. The kept connection presents it from then on and drops the
  tunnels made with the old one; a command still holding the old one
  changes nothing. (The owner's change also makes the relay drop the relay
  connection admitted with the old version; the next command connects again
  and is admitted with the new one.)
- The kept connection closes after 10 minutes without a call (when the key
  cache lets the key go too), at once when the connection ends (§11), and
  when the gateway stops. A command still using it finishes first.

Limits per connection: 120 calls a minute, 20 `session_start` an hour.

## 9. State

`Backend` stores, per server:

| Record | Fields |
|---|---|
| client | `client_id`, source (`cimd`/`dcr`), name, `client_uri`, redirect URIs, verified, fetched/cache-until, created, last used |
| authorization | id hash, client, redirect URI, state, code challenge, resource, account, connection, created, expires |
| connection | `mc_` + ULID, account, owner (empty until linked), `client_id`, state (§5.7), sealed key, key version, `grant_id` (empty until approved), pairing code and expiry, unanswered requests today, browser and time of consent, created, approved, last used, ended |
| code | hash, connection, client, redirect URI, code challenge, resource, expires, used |
| token | hash, kind, connection, family, created, expires, rotated, revoked |

The Grant itself stays where the relay keeps grants. `Sweep` (every 10
minutes, with the server's existing sweep) deletes expired authorizations,
codes and tokens, deletes ended connections after 30 days, and removes stale
DCR clients. The gateway's loop ends connections never approved and unused
for 30 days.

## 10. Key custody

```go
type Vault interface {
    Seal(plaintext, aad []byte) (sealed []byte, err error)
    Open(sealed, aad []byte) ([]byte, error)
}
```

- The default vault is AES-256-GCM under a 32-byte master key read from a
  file at start (mode 0600, not in the database, not in the environment
  file). The sealed form starts with a key version byte, so the master key
  can rotate (re-seal on read).
- `aad` = `"aide-mcp-key-v1\0" + connection_id`, so a sealed key copied
  to another row doesn't open.
- Database backups therefore hold only sealed keys. A cloud KMS can implement
  the same interface later.
- **Destroying the sealed key is the revocation that needs no one else**: no
  copy of the private key exists outside the vault, the 10-minute cache and
  the connection's kept relay connection (§8), which closes 10 minutes after
  the last call and when the connection ends.

## 11. Lifecycle

| Event | What happens |
|---|---|
| Agent product disconnects (RFC 7009 on the refresh token) | connection ended: tokens revoked, sealed key deleted, Grant (if any) revoked through the relay (`ApplyRevocations`) |
| Owner revokes in the app (Grants list, MCP badge) | existing `RevokeClient`: relay revocation + end-to-end push to machines; the gateway sees the Grant revoked and ends the connection |
| Owner disconnects in the hosted console ("Connected Apps"), approved or not | same as the first row |
| Owner dismisses the approval sheet | the request expires; it is sent again the next time the app is used |
| Owner renews or changes access in the app | `UpdateClient` re-signs at version+1; the gateway adopts it via `GetLatestGrant`; tokens keep working |
| Grant expires | refresh answers `invalid_grant`; the agent product sends the person through consent again, which makes a new connection. An app that never asks again: the sweep ends the connection (工单 #239 G-01) |
| No refresh token works any more (unused for 30 days, or revoked) | the sweep ends the connection, so that it no longer counts against the owner's 10 (工单 #239 G-01) |
| Not approved, and unused for a day | `expired`, as in §5.7 |
| Not approved, and 10 newer ones waiting | `revoked`, as in §5.7 |
| Owner reset (`ForgetOwner`) | all of the owner's connections end |

The app reminds the owner 7 days before an MCP Grant expires, with Renew (the
CLI already warns; the app gains the same for MCP connections).

## 12. Security analysis

| Threat | Mitigation |
|---|---|
| Server compromise | Acts as each approved MCP connection within its Grant, sees those sessions (accepted, disclosed in §4.1); cannot make a connection reach a machine without Touch ID, widen access, touch non-MCP clients or machine administration, or outlive the Grant's expiry. Self-hosting removes the third party. |
| Stolen access or refresh token (agent product breach, logs) | Opaque, 1-hour access tokens; refresh rotation with reuse detection; revocation in three places; bound to `resource` |
| Consent phishing (attacker's client, victim approves), including late approval | Client and redirect host shown, verified/unverified, loopback warning; product, host and time of connection in the Touch ID sheet; the custodian sentence |
| Authorization code interception | PKCE S256 only; single-use 10-minute codes bound to client, redirect URI and resource |
| Mix-up between authorization servers | `iss` in every authorization response |
| Open redirect | Errors before redirect URI validation never redirect; exact matching |
| CSRF / clickjacking on consent | Browser-bound authorization id, same-origin POSTs, `frame-ancestors 'none'` |
| SSRF through CIMD fetches | §5.2 network rules |
| DCR flooding, connection flooding before approval | per-IP limits, 10 approved connections per owner, at most 10 waiting besides (the oldest makes room), unapproved connections end after a day unused, approval requests only when the app is used, at most one pending per connection |
| Prompt injection in the agent product | Access narrowed in the approval sheet; agent output labelled untrusted; per-connection rate limits; machine pause still works |
| Token passthrough | The gateway never forwards OAuth tokens; machines see only Aide credentials |

## 13. Self-hosted relays

`aide-relay serve --mcp` mounts the gateway with its state in
`<data-dir>/mcp.db` (SQLite) and the vault key in `<data-dir>/mcp-vault.key`
(created on first start). The issuer is the relay's public URL
(`--public-url`, default from `--domain` or the listen address);
`--setup-url` says where people get the Mac app. There are no accounts:
`SingleOwner` answers with the relay's one owner (none before it is
claimed, which gives `awaiting_setup`).

**The address has a key.** With no sign-in, anyone who could reach the
relay could start a connection and put an approval request on the owner's
devices. So the resource is `<public URL>/mcp/<key>`, a random key of 130
bits kept in `<data-dir>/mcp-url` (`KeyedResource`):

- Only the owner's devices learn it (`GetMCP` on the owner's control
  stream), and show it to copy: the Mac in Settings › Account & Devices › Advanced,
  the iPhone in Account and Devices and in Connect Your Agent. On the server,
  `aide-relay mcp-url` prints it. The official service's address,
  `https://mcp.aide.io/mcp`, has none: its sign-in does that job.
- Nothing served to others names it: the bare
  `/.well-known/oauth-protected-resource` isn't served, errors don't quote
  it, the log doesn't print it. `/mcp` and wrong keys answer 404, saying
  where to copy the address.
- An authorization must name it as its `resource` (RFC 8707, which MCP
  clients send); without one it is refused.
- `aide-relay mcp-url --new` makes a new key for an address that got
  out, once the relay restarts. Apps connected with the old one connect
  again with the new one.

The key keeps strangers from asking; it doesn't approve anything. With it,
a connection is bound as on the official service: the limits of §5.7 and
the per-IP registration limit, waiting connections that can't keep the
owner's own apps out, and nothing reaching a machine without Touch ID.

**Behind a reverse proxy** (工单 #81). The gateway sends the browser back
to the app with `302 Location: <redirect_uri>?code=…&iss=…&state=…`, where
`<redirect_uri>` is exactly what the app asked for (for Claude Code, Codex
and the like `http://127.0.0.1:<port>/callback`, a port of the moment).
Nothing of how the request reached it changes that: the issuer is
`--public-url`, never the request's `Host` or `X-Forwarded-*`
(`TestCallbackIsTheRegisteredRedirect`). A proxy that rewrites `Location`
headers can still change it on the way out. Lucky's automatic reverse proxy
was seen to (2026-11-23, twice): the browser landed on
`https://<relay domain>/lucky_auto_reverseproxy_<hash>/callback?code=…&state=…`
instead of the loopback address. The likely reason is that the relay
behind it listens on 127.0.0.1 too, so a loopback `Location` looks like
the proxied server's own address. This was not reproduced against Lucky
itself; the gateway's side is settled by the code and that test.

- On the proxy: don't rewrite `Location` (or rewrite only the relay's own
  address, never `127.0.0.1`/`localhost` with another port), and prefer a
  host of its own for the relay (`relay.example` → the relay) over a path
  prefix, so that nothing needs rewriting. `--public-url` is then that
  host, and the relay's own redirects (`/oauth/consent?id=…`, all relative
  to it) need no help.
- For whoever connects: the code and state are right even when the address
  was rewritten. Take them from the address the browser landed on (`code`,
  `state`, `iss`) and don't compare its base with the registered
  `redirect_uri`; the token request still sends the registered one, which
  is what the gateway checks.
- Per-address limits (the 10 registrations an hour, and the client
  metadata documents not seen before) count the peer's address. Behind a
  proxy that is the proxy's, so every caller shares one count. Name the
  proxy with `--trusted-proxy` (addresses or CIDR prefixes, comma-separated;
  or `AIDE_RELAY_TRUSTED_PROXIES`), and from it they count the caller it
  names in `X-Forwarded-For`: the last address there that is not a trusted
  proxy, so what a caller wrote in the header itself counts for nothing
  (工单 #239 G-L06). Off by default; name only a proxy that adds the
  caller's address to the header, since a trusted peer's header is believed.

## 14. Testing

- `pkg/mcpgw` unit tests: authorization request validation (errors shown
  versus redirected with `state` and `iss`, loopback ports, the consent page
  bound to its browser, CSRF), code replay revoking its tokens, refresh
  rotation with the retry window and theft detection, unapproved
  connections expiring, Client ID Metadata Documents (verified, unverified,
  and each malformed kind), the fetch client refusing private addresses,
  vault binding, redirect matching, labels; a connection's calls sharing one
  relay connection, closed after 10 minutes without a call and when the
  connection ends, and going on after the owner re-issued the grant.
- `internal/cli`: the tools mirror the commands; arguments map to flags
  (values starting with "-" stay values); `Exec` answers with documents; a
  `Peer` keeps one relay connection for its commands, presents the newest
  grant any of them picked up, and stays open for a command still using it.
- Signer: a custodial grant's card says who holds the key.
- `e2e/mcp_test.go` (`TestMCPGateway`), real binaries: an app discovers the
  server from a 401, registers, and connects before Aide is set up (every
  tool says how to set it up); the owner sets up the Mac and the approval
  request reaches it by itself with its custodian; approval makes the same
  tokens work; `session_start --wait`, `session_send`, `session_events`, a
  missing session; the Mac going offline (machine listed offline, a session
  unreachable) and an app connected meanwhile, whose request reaches the Mac
  when it is back; a session another agent started is visible and not
  steerable; refresh; a second app approved on the consent page itself, its
  code replayed, then disconnecting (RFC 7009) and its grant revoked; the
  owner revoking the first connection.
- `e2e/latency_test.go` (`TestMCPRoundTrips`), real binaries, the Mac's link
  behind a proxy that delays every byte: a connection's first call costs the
  E2E handshake and the call, later ones one round trip to the machine; after
  the owner renames the connection, the next call makes a tunnel with the
  new grant, and the connection stays active.
- Manually with Codex (`codex mcp add <name> --url <relay>/mcp`, then
  `codex mcp login`): Codex registered with its Client ID Metadata Document
  (`https://chatgpt.com/oauth/codex/client.json`, shown verified), and
  `codex exec` ran `project_list` and `session_start` against the relay.

## 15. Milestones

1. Done: protocol (`custodian`), relay (`SubmitCustodialPairing`,
   `PairingResult`), owner (custodian carried into the grant, visibility ALL
   by default), signer and app display, `cli.Exec`/`cli.Tools`, `pkg/mcpgw`,
   `aide-relay serve --mcp`, tests.
2. Hosted wiring in the center (PostgreSQL backend, routing for
   `mcp.aide.io`, vault key file, sign-in for the consent page,
   threat-model docs).
3. Before release: a Connected Apps page in the console, renewal reminders
   for MCP grants, monitoring, then directory submissions (Claude's
   directory takes one universal URL; ChatGPT apps).

## 16. Open questions

- Verified-client list governance: who adds hosts, and do we show logos for
  verified ones?

## 17. Agent onboarding checklist (work order #122)

Updated in work order #282 to turn **keepalive + push watching** into one
reusable six-step procedure that any new agent can follow from scratch without
private setup steps. Self-hosted agents (Hermes, OpenClaw, Octop): what is
verified for each, and how each connects and is woken, in
[self-hosted-agents.md](self-hosted-agents.md).

Connecting tools, showing online, or running **keepalive alone without listening
for pushes does not count as connected**. Every connecting agent must complete
all six steps below:

1. **Install (`aide` CLI).** For CLI or terminal-capable agents, install the
   official binary in one line (lands in `~/.local/bin`):

   ```bash
   curl -fsSL https://github.com/samir2015dzh/aide/releases/latest/download/install.sh | sh -s -- --cli
   ```

2. **Log in (CLI password via env var, or browser OAuth in managed environments).**
   - **CLI login**: specify the relay address, `--account`, and `--name` (display
     name). Pass the password **only** via `$AIDE_PASSWORD` or
     `--password-stdin` — never put plaintext passwords in shell history or CLI
     arguments, and clear `$AIDE_PASSWORD` immediately after login:

     ```bash
     AIDE_PASSWORD='<password>' ~/.local/bin/aide auth login <relay> --account <account> --name "<display-name>"
     unset AIDE_PASSWORD
     ```

     On a computer where the Aide desktop app is already logged in, run
     `aide auth login --from-app` instead (no password needed).
   - **Managed environments (browser OAuth 2.1 + PKCE)**: where policy keeps
     passwords inside a secret vault and the agent cannot read plaintext
     passwords at all, do **not** use CLI password login. Connect to the relay's
     MCP URL (`https://<relay>/mcp/<key>`, or `https://mcp.aide.io/mcp` on the
     hosted service) via standard browser OAuth 2.1 + PKCE (§5): the owner signs
     in directly on the relay's consent page in their browser, and the password
     never passes through the agent.

3. **Keepalive.** Keep one MCP session open and send a request at least every
   **5 minutes** — an MCP `ping` or any tool call (or periodic `aide` CLI
   activity for a CLI-only agent). Each request grants a **10-minute online
   window** (`relay.ActiveWindow = 10m`; since 工单 #231 a `ping` counts as
   activity, whereas before only tool calls did).

4. **Push watching (core — keepalive alone without listening for pushes does not
   count as connected).** Wire the highest tier your platform supports and state
   explicitly which one you wired (工单 #227, #281, #282):
   - **First choice — MCP event push (long-lived MCP session, §18.1)** and
     **webhook doorbell (`message_wake`)**, equally first:
     - **MCP event push (MCP `2026-07-28` or later, SEP-2575)**: on your
       long-lived MCP session, call `aide_status` to read `messages.push.uri`
       (`aide://inbox/<client_id>` or `aide://inbox/<client_id>?as=<name>`) and
       subscribe via `subscriptions/listen`. Whenever a message enters your
       inbox or a coding session turn finishes, asks a question, or fails, the
       relay pushes `notifications/resources/updated` (carrying
       `_meta["aide/ring"]`) within seconds to wake handling immediately.
     - **Webhook doorbell (`message_wake`)**: for any platform that can give
       Aide an HTTPS endpoint reachable from Aide's relay (public, or on the
       owner's tailnet, `100.64.0.0/10`) — a webhook-woken routine (e.g. a Grok
       Bot routine) or an always-on daemon/gateway with a server of its own.
       Aide rings it within seconds of a message arriving. Setup and payload
       contract: `message_wake`'s description and
       [agent-names.md §7](agent-names.md).
     - **Polling is fallback only**: once push or a webhook doorbell is active,
       polling (`message_list`) may only be used as a low-frequency fallback
       every **5–15 minutes**, never as the primary wake mechanism.
   - **Second choice, internal polling**: an always-on daemon/gateway with a
     built-in scheduler/cron that supports neither MCP push nor a reachable
     HTTPS endpoint schedules periodic `message_list` checks of its own.
   - **Last resort, an external poll hook**: only for a session-based platform
     (woken externally) that can do none of the above: attach an external poll
     hook calling `message_list` and waking the agent on unseen message ids.
   - Acknowledge every handled message with `message_ack` (`held=true` when kept
     aside for the owner).
   - **Turning polling off must not turn handling off (工单 #245)**: a schedule
     and a job's enabled state are two separate switches. When a doorbell (or
     push handler) runs a job that used to poll, keep the job enabled and turn
     off only its schedule (for example an interval of about 100 years); the
     event path must never go through a scheduled job that, once paused or
     disabled, answers the trigger and silently drops it.

5. **Token discipline (MCP OAuth, 工单 #245, #282).** An MCP access token lasts
   **1 hour** (`expires_in=3600`, §5.5) and refresh tokens are **rotating** with
   a **60-second** single-retry grace window (`refreshRetryWindow`): presenting
   an already-rotated refresh token a second time or after the grace window
   triggers reuse detection and **revokes the entire token family** (§5.5).
   Every long-lived MCP connector must therefore enforce three rules:
   - **Proactive rotation by `expires_at`**: compute `expires_at` (issued time +
     `expires_in`); once **less than 5 minutes** remain, call the token endpoint
     (`grant_type=refresh_token`), persist the new access + refresh tokens, and
     reopen the MCP session and push subscription with the new access token
     rather than being cut off at ~59 minutes.
   - **Single refresher per token store**: only one refresher may rotate a given
     token store at a time. If multiple processes or consumers share one stored
     token file/record, acquire an exclusive lock before refreshing and
     **re-read the latest stored token after acquiring the lock** (if another
     process already rotated it, reuse the fresher token instead of re-sending
     the old refresh token). Concurrent refreshes from two consumers sharing a
     token store will trip reuse detection and revoke the whole token family.
   - **Reset reconnect backoff on connection success**: reset exponential
     backoff when a connection succeeds, not when a session ends cleanly (clean
     session exits are rare, so resetting only on clean exit leaves backoff
     pinned at its maximum).

6. **Acceptance criteria.** Setup is complete **only** when the owner sends a
   real message from the Aide app and the agent — with no reminder over another
   channel — is **woken within seconds**, picks it up, replies, and calls
   `message_ack` (`message_status: handled`; the owner sees the reply in the
   conversation). **Showing online does not count**; neither does a `taken`
   status or an endpoint returning `202` — those only prove liveness, a fetch,
   or ring delivery, not end-to-end handling (工单 #245, #282). After changing
   any keepalive, push/wake, token-refresh, or schedule setting, verify again
   with a real message.

### 17.1 Muse-specific onboarding guide (work order #282)

The generic six-step checklist in §17 applies to every agent. **Muse** runs in a
managed sandbox with four concrete runtime constraints (vault-only passwords,
shared token storage across processes, outbound-only MCP push consumption, and a
sandbox egress proxy that strips WebSocket upgrade headers). Follow this
standalone edition end to end without modifying the generic steps above:

#### 1. Browser OAuth only — passwords never pass through the agent

CLI password login (`aide auth login` with `$AIDE_PASSWORD` or
`--password-stdin`) does **not** work for Muse: in Muse's environment, the
owner's Aide password may only enter a password vault or the owner's own
browser, and the agent process never receives the plaintext password.

Use standard **browser OAuth 2.1 Authorization Code + PKCE (`S256`)** against
the relay's remote MCP gateway URL (`MCP_URL = https://relay.example.com/mcp/<key>`,
obtained from `aide-relay mcp-url` or Aide desktop **Settings › Connect ›
Assistants**). Muse handles only the one-time authorization `code` and its own
PKCE `code_verifier`:

1. **Discover endpoints**: send an unauthenticated request to `MCP_URL` (receives
   `401` with `WWW-Authenticate: Bearer resource_metadata="…"`) or fetch
   `GET https://relay.example.com/.well-known/oauth-authorization-server` to read
   `issuer`, `authorization_endpoint` (`/oauth/authorize`), `token_endpoint`
   (`/oauth/token`), and `registration_endpoint` (`/oauth/register`).
2. **Obtain a public `client_id` (no `client_secret`)**:
   - Either use a published CIMD `https://` metadata URL with
     `"token_endpoint_auth_method": "none"`, or
   - Register once via Dynamic Client Registration (`POST <issuer>/oauth/register`,
     `Content-Type: application/json`):

     ```json
     {
       "client_name": "Muse",
       "redirect_uris": ["http://127.0.0.1/callback"],
       "token_endpoint_auth_method": "none",
       "grant_types": ["authorization_code", "refresh_token"],
       "response_types": ["code"]
     }
     ```

     Persist and reuse the returned `client_id` (`dcr_…`; DCR is limited to 10
     registrations per IP per hour). Loopback redirect URIs match any ephemeral
     port at authorize time (RFC 8252 §7.3); an `https://` redirect URI may be
     registered instead if available.
3. **Generate PKCE (`S256`) and `state`, then build the authorize URL**:
   - Generate a cryptographically random `code_verifier` (43–128 URL-safe chars),
     compute `code_challenge = BASE64URL_NOPAD(SHA256(code_verifier))`, and
     generate a random `state`.
   - Build the browser URL (note: `resource` **must** equal `MCP_URL` verbatim
     including `/<key>`):

     ```text
     <authorization_endpoint>?response_type=code&client_id=<client_id>&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcallback&state=<state>&code_challenge=<code_challenge>&code_challenge_method=S256&resource=<url-encoded MCP_URL>
     ```

4. **Owner signs in in their browser and hands back only the code**:
   - Send the authorize URL to the owner. The owner opens it in their own browser
     (start and finish in the same browser: `/oauth/authorize` sets a
     browser-bound `__Host-aide_mcp_authz` cookie valid for 30 minutes), fills
     their Aide account and password from their vault directly on
     `/oauth/consent`, and clicks **Connect** (the server signs the grant
     immediately; no second-device approval is needed).
   - The gateway redirects (`302`) to `<redirect_uri>?code=<code>&state=<state>&iss=<issuer>`.
     Because the owner's browser cannot reach Muse's sandbox loopback, the
     browser lands on an unreachable loopback callback (or a reverse-proxy
     rewritten URL; see §13). The owner copies the callback URL (or the `code`
     and `state` query parameters) from the address bar and sends **only the
     authorization code** back to Muse. The code stays valid for **10 minutes**
     (工单 #96) to allow manual copy-paste.
5. **Exchange the code once and persist atomically**:
   - Verify `state` matches, then `POST <token_endpoint>` with
     `Content-Type: application/x-www-form-urlencoded` (never include
     `client_secret`):

     ```text
     grant_type=authorization_code&client_id=<client_id>&code=<code>&redirect_uri=http://127.0.0.1/callback&code_verifier=<code_verifier>&resource=<MCP_URL>
     ```

     The `code` is **strictly single-use**: presenting it a second time revokes
     the entire token family it issued (`invalid_grant`).
   - Compute `expires_at = issued_at + expires_in` (default `expires_in=3600`,
     1 hour) and atomically write `{access_token, refresh_token, expires_in,
     expires_at, client_id, resource, token_endpoint}` to the token store file
     (mode `0600`).

#### 2. Single refresher per token store — lock, re-read, and adopt (no replay)

Over MCP, `access_token` (`hm_at_…`) lasts **1 hour** (`expires_in=3600`) and
`refresh_token` (`hm_rt_…`) **rotates on every use** (30-day idle expiry) with
only a **60-second single-retry grace window** (`refreshRetryWindow = 60s`,
§5.5). Re-sending an already-rotated refresh token past that window (or a second
time after its single retry) triggers reuse detection and **revokes the entire
token family** (`invalid_grant`), forcing a full browser re-authorization.

In Muse, the long-lived keepalive/push process and short-lived ad-hoc tool calls
(or the fallback poll) share one token store file. Enforce #282 step 5 strictly:

- **One designated refresher (preferred)**: make the long-lived keepalive/push
  process the sole proactive refresher. Ad-hoc tool callers read the latest
  `access_token` from disk; only if the daemon is down or a call gets `401` /
  near-expiry may another process enter the locked refresh path below.
- **Mandatory lock → re-read → adopt-or-refresh sequence**:
  1. Record the `seen_refresh_token` (or store revision timestamp) that prompted
     refresh.
  2. Acquire an OS-level exclusive lock on a sidecar lock file (e.g.
     `flock(LOCK_EX)` on `<token-store>.lock`; do not unlink the lock file while
     processes share it).
  3. **Re-read the latest token store from disk** after acquiring the lock.
  4. **Adopt if already rotated**: if the on-disk `refresh_token !=
     seen_refresh_token` (or on-disk `expires_at - now >= 5m`), **do not replay
     the old refresh token** — adopt the fresher `access_token`,
     `refresh_token`, and `expires_at` from disk, unlock, and reconnect/retry
     with the adopted access token.
  5. **Refresh and persist atomically**: otherwise call `POST <token_endpoint>`
     (`application/x-www-form-urlencoded`) with `grant_type=refresh_token`,
     `client_id`, the on-disk `refresh_token`, and `resource`. Write the new
     tokens and recomputed `expires_at` to a temporary file in the same
     directory (`0600`), `fsync`, and atomically `rename()` over the token store
     **before releasing the lock**.
- **Proactive rotation (<5 minutes left) and session reopen**: whenever
  `expires_at - now < 5m`, execute the locked refresh above, then reopen the
  long-lived MCP session and re-open `subscriptions/listen` with the new
  `access_token` rather than waiting to be cut off at ~59 minutes. If the server
  answers `invalid_grant`, stop retrying immediately and notify the owner to
  re-authorize via step 1.
- **Reconnect backoff reset**: reset exponential reconnect backoff **when a
  connection succeeds** (session initialized and push subscription active), not
  when a session ends cleanly.

#### 3. Push consumption on Muse's side (keepalive session / wake path / fallback poll)

Keepalive alone without listening for pushes does **not** count as connected.
Because Muse runs inside a sandbox without an inbound HTTPS webhook endpoint
reachable from the relay, its primary push mechanism is **MCP `2026-07-28+`
server push (`subscriptions/listen`, §18.1)** over its own outbound long-lived
MCP session, organized into three decoupled components:

```text
Aide Relay (/mcp/<key>)
   │  ▲
   │  │ [1] Keepalive & Push Session (single persistent background process)
   │  │     · MCP 2026-07-28+ Streamable HTTP (routed via tunnel in §17.1 #4)
   │  │     · MCP ping / tool call ≤ every 5 min  ──▶ 10-min online window
   │  │     · Sole proactive token refresher (<5 min left, locked; §17.1 #2)
   │  │     · subscriptions/listen on messages.push.uri
   ▼  │
   │  notifications/resources/updated (_meta["aide/ring"]: {type, as, waiting, text})
   ▼
[2] Wake Path (event-driven trigger into Muse turn)
    · Triggered asynchronously on every push notification (never blocks [1])
    · Starts / wakes a Muse agent turn → message_list → reply / dispatch → message_ack
    · Never routed through a paused or disabled scheduled job (two switches)

[3] Fallback Poll (low-frequency safety net, every 5–15 minutes)
    · Independent timer calling message_list to close any reconnect/rotation gap
    · Reads shared token store under the adopt-first discipline (§17.1 #2)
    · Fallback only — never high-frequency empty polling, never replaces [1]
```

Component wiring details:

1. **Keepalive & Push Session**:
   - Negotiate MCP protocol version **`2026-07-28` or later** (older versions
     cannot subscribe on the stateless gateway).
   - After initialization, call `aide_status` (passing `as` if multiple personas
     share the connection) to read `messages.push.uri`
     (`aide://inbox/<client_id>` or `aide://inbox/<client_id>?as=<name>`), then
     open `subscriptions/listen` (`resourceSubscriptions`) for that exact URI.
   - Send an MCP `ping` (or tool call) at least **every 5 minutes** (recommended
     3–4 minutes) to maintain the **10-minute** online window
     (`relay.ActiveWindow = 10m`).
   - Whenever an inbox message lands or a coding session started by Muse ends a
     turn, asks a question, or fails, the relay pushes
     `notifications/resources/updated` within seconds (`_meta["aide/ring"]`
     carries `{type, as, waiting, text}` — count and instructions only, never
     message plaintext). Re-opening the subscription after a drop or token
     rotation immediately pushes any waiting count.
   - Keep this process lightweight and non-blocking: hand push notifications off
     asynchronously to the Wake Path so a slow agent turn never stalls pings or
     token rotation.
2. **Wake Path**:
   - On each `notifications/resources/updated` (the relay already coalesces
     bursts to at most once per 2 seconds; Muse may also coalesce locally),
     immediately trigger a Muse handling turn.
   - The woken turn reads unread messages via `message_list`, handles/replies
     (`message_send` or session dispatch), and acknowledges every handled item
     with `message_ack` (`held=true` when kept for the owner).
   - **Two-switch rule (工单 #245)**: keep the Wake Path independent of any
     polling schedule; turning off or slowing down the Fallback Poll must never
     pause or disable the handler that the Wake Path triggers.
3. **Fallback Poll**:
   - Run an independent low-frequency poll every **5–15 minutes** calling
     `message_list` strictly as a safety net for reconnect windows or missed
     wakes.
   - Share the token store using the locked read/adopt rule in #2 above so the
     fallback poll never races the Keepalive & Push Session on refresh tokens.
4. **Acceptance check**: the owner sends a real message from the Aide app with
   no reminder on any other channel → `[1]` receives
   `notifications/resources/updated` within seconds → `[2]` wakes Muse → Muse
   fetches, replies, and calls `message_ack` (`message_status: handled`).
   Showing online, `taken`, or `202` does not count.

#### 4. Bypassing the sandbox egress proxy via a tunnel (WebSocket upgrade & streaming)

Muse's sandbox default egress HTTP proxy (`HTTP_PROXY` / `HTTPS_PROXY`) strips
or rejects HTTP/1.1 `Upgrade: websocket` and `Connection: upgrade` headers (so
direct WebSocket connections — such as `wss://relay.example.com/v1/connect` with
subprotocol `aide.v1` — fail during handshake instead of returning `101
Switching Protocols`), and an inspecting L7 egress proxy can also buffer or
prematurely close long-lived streaming push responses (`subscriptions/listen`).

Route Muse's real-time Aide connections around the sandbox egress proxy through
a Layer-4 tunnel:

1. **Establish an L4 TCP / SOCKS5 / opaque tunnel**: bring up a tunnel that
   passes raw TLS/TCP end to end without L7 HTTP header rewriting or response
   buffering — for example an SSH dynamic SOCKS5 proxy
   (`ssh -N -D 127.0.0.1:<socks_port> …`), an SSH local port forward
   (`ssh -N -L 127.0.0.1:<local_port>:relay.example.com:443 …`), or a
   WireGuard/tailnet route.
2. **Override sandbox proxy environment variables for the real-time connector**:
   do **not** let the Keepalive & Push Session (or any WebSocket/CLI client)
   inherit the sandbox's `HTTP_PROXY` / `HTTPS_PROXY`. Unset `HTTP_PROXY` and
   `HTTPS_PROXY` in that process's environment and route it explicitly through
   the local tunnel (e.g. `ALL_PROXY=socks5h://127.0.0.1:<socks_port>`, or a
   custom transport dialing `127.0.0.1:<local_port>`).
3. **Preserve DNS resolution, TLS SNI, and `Host` without disabling TLS
   verification**:
   - With SOCKS5, use `socks5h://` (not `socks5://`) so DNS resolves at the
     tunnel exit rather than inside the restricted sandbox.
   - With local TCP forwarding (`127.0.0.1:<local_port>` →
     `relay.example.com:443`), keep TLS `ServerName` (SNI) and the HTTP `Host`
     header set to `relay.example.com` so certificate verification and virtual
     hosting work normally; **never** skip TLS certificate verification.
4. **Supervise tunnel liveness and couple reconnect recovery**: configure tunnel
   keepalives (e.g. SSH `ServerAliveInterval=30`, `ServerAliveCountMax=3`,
   `ExitOnForwardFailure=yes`, under an auto-restart supervisor) so idle NAT or
   firewall timeouts cannot silently stall the connection. Whenever the tunnel
   restarts, the Keepalive & Push Session must tear down the dead connection,
   reconnect through the restored tunnel, re-open `subscriptions/listen` (which
   immediately re-notifies any waiting inbox items), and reset backoff only
   after session + subscription succeed.
5. **Verify both ends**:
   - **Sandbox side**: confirm a WebSocket upgrade through the tunnel succeeds
     with `101 Switching Protocols` (e.g. probing
     `wss://relay.example.com/v1/connect` with `Sec-WebSocket-Protocol: aide.v1`)
     **and** confirm `subscriptions/listen` streams
     `notifications/resources/updated` within seconds without proxy buffering.
   - **Relay side**: if `aide-relay` sits behind a reverse proxy (Nginx/Caddy),
     confirm that proxy also forwards `Upgrade` / `Connection: upgrade`,
     disables response buffering (`proxy_buffering off`), and sets long
     read/send timeouts.

## 18. Pushes and inbound webhooks (工单 #281)

### 18.1 An inbox pushed over the MCP connection

An MCP client that keeps its connection open and speaks MCP 2026-07-28 or
later (SEP-2575: `subscriptions/listen` with `resourceSubscriptions`) is woken
without polling. `aide_status` gives its inbox as a resource,
`messages.push.uri`: `aide://inbox/<client id>`, or
`aide://inbox/<client id>?as=<name>` for a name under it
([agent-names.md](agent-names.md)). It subscribes to its own inbox only.
When a message lands for it (the post office's message hook, the same one the
doorbells ride on: `onMessage`), the gateway sends
`notifications/resources/updated` for that URI within moments, its
`_meta["aide/ring"]` the doorbell's ring body (how many wait, how to read
them; never the message). A burst is one push (2 s apart at least); what
waits unread is pushed again after 15 minutes and an hour, as a doorbell
rings again. Subscribing tells it at once of what already waits. Reading the
resource gives the same body.

Nothing is lost when the push way is cut: the messages stay in the post
office, `message_list` finds them, and a subscription opened again is told of
them. A client on an older protocol is refused with what to do instead
(`message_list` with `wait`, or the doorbell): the gateway is stateless, and
an old-style subscription would outlive its request. The onboarding checklist
(§17) puts it equally first with the doorbell.

Session news to an agent that started a session (a turn ended, waiting for
input, failed) goes through the same inbox, so it is pushed the same way; its
text now ends with the session's title.

### 18.2 Inbound webhooks into a chat

The owner makes a hook in a chat (a room kept on its host machine): Aide app,
the chat's 更多 menu or the conversation's 「Webhook 入口」 button. Kinds:

- **generic**: `POST <relay>/hooks/<hook id>` with
  `Authorization: Bearer <token>` and JSON `{"message": "…", "title": "…",
  "event": "…", "url": "…"}` (only `message`, or `text`, is required), or
  plain text. `Idempotency-Key` makes a retry land once.
- **github**: GitHub's webhook (Content type `application/json`), checked by
  `X-Hub-Signature-256` with the hook's secret; `X-GitHub-Delivery` makes a
  redelivery land once. `ping`, `push`, pull requests and their reviews,
  issues and comments, workflow runs, checks and releases are written up in a
  few lines; other events by name.

Slack and Telegram are not in this batch.

The machine makes the hook's id and its token or secret (256 random bits),
shows it to the owner once, and registers the hook with the relay
(`aide.relay.v1.HookService`, machines only): a generic hook's token as its
SHA-256 alone; a GitHub hook's secret sealed in the gateway's vault. Renewing
replaces it, and the old one stops working at once. Tokens never go in URLs,
and nothing logs one or a request's headers.

A request is checked before anything else: unknown hook 404, wrong token or
signature 401, over 64 KiB (GitHub 2 MiB) 413, nothing to say 400, more than
30 a minute per hook 429 with `Retry-After: 60`. One let in is answered `202`
with `{"receipt": "msg_…", "status": "waiting", "status_url": …}`; the same
event within 7 days is answered `200` with its first receipt and
`"duplicate": true`, counted, not delivered again. `GET <status_url>` with
the same Bearer token (a GitHub hook's secret) says what became of it:
`waiting` (at the post office: the machine is away), `taken`, `handled` (in
the chat), `refused`, `expired`.

The relay seals the event (`aide.inbox.v1.HookEvent`) to the machine's inbox
key and puts it in the post office, where it waits while the machine is
away. The machine takes it only for a hook of its own, and puts it in the
chat as a message from `hook` (`RoomMessage.hook`), shown as an external
event; it starts the chat's turn as the owner's word does, and the members it
is for are woken with it framed as external data, not the owner's
instruction. The owner's test goes the same way, through the relay and the
post office, and says whether and how fast it reached the chat; it wakes
nobody. Deleting a chat deletes its hooks.

