# rust/

Aide's programs: the relay (`aide-relay`), the machine and owner program (`aided`), the agents' command line (`aide`) and the phone apps' core. The end-to-end suite (`aide-e2e`) is what each of them must pass.

| Crate | What it is |
|---|---|
| **The programs** | |
| `crates/aide-relay` | the relay: accounts, admission and routing, the store, the post office, `serve --mcp` ([docs/rust-relay.md](../docs/rust-relay.md)) |
| `crates/aide-daemon` | `aided`: `aided run` as a machine, as the owner role behind the app (`--owner`) or both; login, doctor, status, service, project, roots, config, update, erase, uninstall. `AIDE_FAKE_PROVIDERS=1` runs a scripted fake agent, for tests |
| `crates/aide` | `aide`: `aide-cli`, with Antigravity's sign-in and self-update |
| `crates/aide-mobile` | the phone apps' core as a library, `libaidecore`: JNI and its Java classes (`android/`), a C interface and its Objective-C wrapper (`include/`, `ios/`) |
| **What they are made of** | |
| `crates/aide-machine` | the machine: its store (`aided.db`), projects, workspaces and git, sessions and their turns, agents and their accounts and quotas, rooms, letters, automations, DSH's bridge, the relay link and grants |
| `crates/aide-provider` | the coding agents: what a provider is, and Claude Code, Codex, the ACP agents and the others behind it; their processes, sign-ins and usage |
| `crates/aide-agy` | Antigravity's side of the machine: `.antigravityignore`, its output slimmed, its batch tools, the app's own conversations read |
| `crates/aide-catalog` | the ACP Registry's agents and the open model catalog, with snapshots built in (`data/`) for offline use |
| `crates/aide-owner` | the owner role: profiles, `owner.db`, the replica of the owner's world, machines, agents and contacts, the local API the apps call, and the phone's core (`mobile`; the `aide-mobile-core` program runs it for the tests) |
| `crates/aide-session` | what the owner and the machine share of sessions: lists, views, work counts, and the traits the owner reaches its own device's machine through |
| `crates/aide-cli` | the CLI's commands: the whole `aide` program (`main`), one command run for the MCP gateway (`exec`), hooks and the watch; the command line parser and the login that `aided` uses too |
| `crates/aide-mcpgw` | the MCP gateway, in the relay's process: OAuth and the consent page, the MCP server and its tools, doorbells, inbound webhooks, pushes ([docs/mcp-gateway.md](../docs/mcp-gateway.md)) |
| `crates/aide-update` | Aide updating itself: signed releases checked, installed over the programs, undone when the new version does not connect ([docs/machine-updates.md](../docs/machine-updates.md)) |
| `crates/aide-peer` | both ends of a connection through the relay: the WebSocket, tunnels to machines and the TLS in them, limits and error reasons |
| `crates/aide-yamux` | yamux, which the relay's peers multiplex their one connection with |
| `crates/aide-net` | the way out to the web: the environment's proxy, and whom TLS trusts |
| `crates/aide-identity` | keys, signed envelopes, the trust chain and sealing |
| `crates/aide-proto` | the messages and Connect services of `proto/`, generated at build time from `aide.binpb` |
| `crates/aide-sqlite` | SQLite as every store opens it: pragmas, migrations, WAL checkpoints |
| `crates/aide-local` | endpoints on one computer that only this user can open (Unix sockets, Windows named pipes), and who is at the other end |
| `crates/aide-sys` | aided on the computer it stays on: the background service (launchd, systemd, Task Scheduler), memory pressure and power saving, keeping it awake while agents work, each agent's memory limit on Linux |
| `crates/aide-proc` | starting programs: spawning, a new terminal's PATH and environment, the open-file limit |
| `crates/aide-base` | what all of them share: the data folders and their locks, environment variables, the names from before the rename, addresses, URLs and quoting |
| **Tests** | |
| `crates/aide-e2e` | the end-to-end tests: real programs, scripted agents; one file a subject in `src/cases`; `src/bench` is `aide-bench`, the load test ([docs/perf.md](../docs/perf.md)) |
| `crates/aide-fakes` | the scripted agents they run (`fakeacp`, `fakeclaude`, `fakecodex`), and the kept answers' helper (`golden`) |

## Building

- Here in `rust/`, `cargo build -p aide-relay -p aide-daemon -p aide` builds the programs for this computer. Neither buf nor protoc is needed.
- `VERSION=v0.2.42 scripts/build-programs.sh linux amd64 dist/programs` builds them as a release has them (cargo profile `programs`); `scripts/release.sh` and the desktop packagers take them from the folder `AIDE_PREBUILT` names. The `rust-programs` workflow, run by hand, builds them for every system, with the Windows and Mac apps carrying them, to try before a release.
- `apps/android/scripts/build-core.sh` and `apps/ios/scripts/build-core.sh` build `aidecore.aar` and `Aidecore.xcframework` from `aide-mobile` (cargo profile `mobile`).
- `make generate` rebuilds `crates/aide-proto/aide.binpb` from `proto/` with `buf`, which `pnpm install` brings (CI checks it is current).
- A build for the tests of updates names other releases and another key as it is compiled: `AIDE_UPDATE_RELEASES`, `AIDE_UPDATE_PUBLIC_KEY`, `AIDE_UPDATE_TEST_INTERVAL`, `AIDE_UPDATE_VERIFY_WITHIN` and `AIDE_VERSION`. `aide-e2e -build-releases <dir>` makes them.

## Testing

- `make test-rust` runs what CI runs: `cargo fmt --check`, `clippy -D warnings`, `cargo test`.
- `make e2e RUN='^TestSessionList$'` builds the programs and runs one end-to-end test; so does, here, `cargo run -p aide-e2e -- -run '^TestSessionList$' -v`. `AIDE_E2E_BIN_DIR` names a folder of programs to test instead; `AIDE_E2E_AIDED` and `AIDE_E2E_CLI` one program, another release's say.
- **Kept answers.** Much of what these programs say (error texts, documents, files, help, signed bytes) is read by other versions of Aide, so it is kept beside the tests, in `tests/golden`, and every answer must be the one kept. `AIDE_UPDATE_GOLDEN=1 cargo test …` writes what the code answers now, for a change that is meant; look at the diff. An answer over 600 bytes is kept as its hash, and the failure prints the new one. The databases kept there (`*.db.gz`) are ones earlier releases left, which these must open and go on with.
