# Third-Party Licenses and Attributions

Aide uses and references the following open-source projects. Only permissive
licenses (MIT / Apache-2.0 / BSD) are used; copyleft (GPL/AGPL) components are
strictly excluded.

## ACP Protocol & Registry (#110)

- **agentclientprotocol/registry** (Apache-2.0) — https://github.com/agentclientprotocol/registry
  Official ACP Registry catalog schema, platform distribution metadata, and
  bundled fallback snapshot (`rust/crates/aide-catalog/data/acp-registry.json`).
- **pingdotgg/t3code** (MIT) — https://github.com/pingdotgg/t3code
  Architectural reference for generic ACP provider layering, v2/v1 protocol
  negotiation, SHA-256 verified registry installs, and truthful capability
  declarations.
  Copyright (c) Ping Labs / t3code contributors — MIT License.

## Open Model Metadata Catalog (#114)

- **anomalyco/models.dev** (MIT) — https://github.com/anomalyco/models.dev
  Open model metadata catalog (context window, max output tokens, capabilities).
- **BerriAI/litellm** (MIT) — https://github.com/BerriAI/litellm
  `model_prices_and_context_window.json` pricing and token-limit reference.

A snapshot of both is built in (`rust/crates/aide-catalog/data/model-catalog.json`).

## Session Checkpoints & Weak-Network Recovery (#113, #115)

- **entireio/cli** (MIT) — https://github.com/entireio/cli
  Design reference for hidden-ref git checkpoints that never pollute user branches.
- **K9i-0/ccpocket** (MIT) — https://github.com/K9i-0/ccpocket
  Design reference for offline outgoing queues, idempotency keys, and reconnect catch-up.

## Question answers and agent CLI updates (#179, #178)

- **getpaseo/paseo** (Apache-2.0) — https://github.com/getpaseo/paseo
  `split_answer` (`rust/crates/aide-provider/src/types.rs`) is adapted from its `splitMultiSelectAnswer`
  (`packages/server/src/server/agent/providers/question-card-answer.ts`) and
  its tests; the agent CLI update check follows its `release-check.ts` and
  `update-command.ts`.
  Copyright (c) paseo contributors — Apache License 2.0.

## Session pull requests, diff notes, automations, agent accounts (#188, #189, #190, #191)

- **stablyai/orca** (MIT) — https://github.com/stablyai/orca
  Copyright (c) 2026 Lovecast Inc. — MIT License.
  `rust/crates/aide-machine/src/pullrequest.rs` ports its check status/conclusion
  mapping (`src/main/github/api/github-read-response.ts`) and its "no pull
  request" error match (`src/main/github/client/gh-error-predicates.ts`);
  `apps/desktop/src/renderer/src/session/prMessages.ts` adapts its broken-check
  test, fix prompt, check order and review-comment prompt
  (`src/shared/source-control/checks/pr-checks-fix-prompt.ts`,
  `src/shared/source-control/checks/pr-check-severity-order.ts`,
  `src/shared/source-control/review-comments/pr-comments-resolution-prompt.ts`).
  The diff notes (#188), scheduled automations (#189) and agent accounts
  (#191) follow its Annotate AI Diff, Automations and Codex account designs
  without its code.

## The programs (`rust/`)

Its crates come from crates.io only, and `cargo deny check` (`rust/deny.toml`,
in CI) fails on any license outside this list: MIT, Apache-2.0 (also WITH
LLVM-exception), BSD-1-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, CC0-1.0,
MIT-0, Unlicense, CDLA-Permissive-2.0. A crate that offers a copyleft license
as one choice beside a permissive one (`r-efi`, only for UEFI targets) is taken
under the permissive one. `cargo deny list` in `rust/` gives every crate with
its license. The main ones, first those of the relay:

- **tokio**, **hyper**, **h2**, **tower**, **tokio-tungstenite** (MIT) — async
  runtime, HTTP/1.1 and HTTP/2, WebSocket.
- **connectrpc**, **buffa** (Apache-2.0) — Connect RPC and protobuf code
  generated from `proto/`.
- **rustls**, **rustls-acme** (Apache-2.0 OR MIT, rustls also ISC) — TLS and
  Let's Encrypt certificates; **aws-lc-rs** / **aws-lc-sys** (ISC, Apache-2.0,
  MIT, BSD-3-Clause) — its cryptography; **webpki-roots**
  (CDLA-Permissive-2.0) — the Mozilla root certificates.
- **rusqlite** / **libsqlite3-sys** (MIT) — SQLite, whose bundled source is in
  the public domain.
- RustCrypto **p256**, **argon2**, **blake2**, **sha2**, **hpke**, **aes-gcm**,
  **chacha20poly1305** (Apache-2.0 OR MIT); **curve25519-dalek**,
  **x25519-dalek** (BSD-3-Clause).
- **clap** (Apache-2.0 OR MIT) — the command line.

The owner role (`aide-owner`) adds, to check and re-encode the icon an agent's
grant shows: **image**, **png**, **zune-jpeg** (MIT OR Apache-2.0, zune-jpeg
also Zlib) and **moxcms** (BSD-3-Clause OR Apache-2.0); and, for the days and
hours of the work counts in a time zone, **jiff** (Unlicense OR MIT).

The phone core as a Rust library (`aide-mobile`, built into the Android and
iPhone apps) adds, for its JNI methods, **jni-sys**
(MIT OR Apache-2.0; its **jni-sys-macros**, the same, only builds it).

The ACP registry's installs (`aide-catalog`) add, to unpack an agent's
download: **zip** (MIT), **tar**, **flate2** and **bzip2-rs** (MIT OR
Apache-2.0; bzip2-rs is a pure-Rust decoder, so no bzip2-licensed C code
is built); DSH's session logs (`aide-provider`) are read with **ruzstd**
(MIT).

How the programs reach the web (`aide-net`) adds **rustls-platform-verifier**
(MIT OR Apache-2.0), which asks Windows, macOS and iOS whom they trust.

The machine's configuration file (`aide-machine`, `aided config`) is read and
written with **yaml-rust2** (MIT OR Apache-2.0).

The `aide` command line (`aide-cli`) carries the shell completion scripts that
**spf13/cobra** (Apache-2.0) — https://github.com/spf13/cobra — generates for
it (`rust/crates/aide-cli/src/completion/`), and words its help and errors as
cobra does.

Code carried over from Go projects, rewritten in Rust:

- **golang/go** (BSD-3-Clause) — https://github.com/golang/go
  Parts of its standard library: among them `net/url`, `strconv.Quote` and its
  Unicode tables (`rust/crates/aide-base`), `encoding/pem`, `crypto/x509`'s
  PKCS #8 and `regexp/syntax`'s checks (`rust/crates/aide-identity`), and
  `syscall`'s error texts (`rust/crates/aide-proc`).
  Copyright (c) 2009 The Go Authors.
- **hashicorp/yamux** (MPL-2.0) — https://github.com/hashicorp/yamux
  `rust/crates/aide-yamux` is a port of its session and stream state machines.
  Copyright (c) 2014 HashiCorp, Inc.
