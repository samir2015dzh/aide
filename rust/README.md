# rust/

Aide's components in Rust (工单 #320). They speak the same protocol as the Go code and replace it one component at a time, aide-relay first; Go's end-to-end suite is what each one must pass.

| Crate | What it is |
|---|---|
| `crates/aide-proto` | The messages and Connect services of `proto/` (buffa + connectrpc), generated at build time from `aide.binpb` |
| `crates/aide-identity` | `pkg/identity`'s keys, signed envelopes, trust chain and sealing |
| `crates/aide-yamux` | yamux as hashicorp/yamux speaks it (the relay's peers multiplex with it) |
| `crates/aide-peer` | the client side (`pkg/transport`'s dialing, `internal/peer`): the relay connection, tunnels to machines and the end-to-end TLS in them |
| `crates/aide-cli` | the CLI's 24 tool commands (`internal/cli`'s `Exec`, what the MCP gateway runs for an agent): the same JSON documents, exit codes and tool descriptions |
| `crates/aide-mcpgw` | the MCP gateway (`pkg/mcpgw`), to run in the relay's process; so far its store, the Go gateway's `mcp.db` table for table, its vault (`mcp-vault.key`), its authorization server: OAuth, client registration, the consent page and connections, and its MCP server: Streamable HTTP (stateless, as the go-sdk answers), the command tools over the agent's own relay connection, `aide_status`, uploads and the inbox resource, and its doorbells: `message_wake`, wake links and requests, the webhooks it rings and the relay's doorbell calls, the machines' inbound webhooks (`/hooks/{id}`, generic and GitHub, their receipts and the relay's hook calls), and the pushes to an agent's inbox (`subscriptions/listen`); `aide-relay serve --mcp` starts it |
| `crates/aide-relay` | the relay, with the Go relay's protocol, store and command line |

- `make generate` rebuilds `crates/aide-proto/aide.binpb` from `proto/` (CI checks it is current); building needs neither buf nor protoc.
- `make test-rust` runs what CI runs: `cargo fmt --check`, `clippy -D warnings`, `cargo test`.
- Golden samples shared with the Go code are in `crates/aide-identity/tests/golden`: `go.json` is made by `go test ./pkg/identity -run TestRustGolden -update-rust-golden` and checked by the Rust tests; `rust.json` is made by `AIDE_UPDATE_GOLDEN=1 cargo test -p aide-identity --test golden` and checked by the Go tests. Each side verifies what the other signed and opens what the other sealed, and the error texts must match word for word, since the relay hands them to peers.
- Tests that need the Go end build it from `tests/testdata` (Go leaves `testdata` out of `./...`): `aide-yamux` runs hashicorp/yamux against it; `aide-relay` dials it with `pkg/transport` as machines and agents do, first against the Go relay and then against the Rust one, on the same data directory; `aide-peer` dials a Go relay and a Go machine it runs, as an agent with credentials the relay issued; `aide-cli` runs the same commands with its exec on one such world and with Go's `cli.Exec` on another, and compares the documents once each world's ids and times are set aside; `aide-mcpgw` fills `mcp.db` from one fixture with the Go gateway's store and with its own, and each reads back and changes the databases either made; `aide-relay` asks the Go relay's gateway and its own the same OAuth and consent requests and compares the answers and the grants each signed, then, with a Go machine on each relay, the same MCP requests (tools, uploads, resources, doorbells, inbound webhooks, listens, malformed bodies) and their answers byte for byte, and the hook events each sealed to its machine.
