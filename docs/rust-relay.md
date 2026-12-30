# The Rust relay

From v0.2.42 `aide-relay` is the Rust one in `rust/` (工单 #320): the image
(`:v<version>`, and `:latest` once a release is promoted) and the
`aide-relay-linux-*` binaries. It speaks the same protocol as the Go one in
`cmd/aide-relay`, takes the same settings, serves MCP the same way
(`AIDE_RELAY_MCP=1`) and keeps the same data directory. To update, replace
the image or the binary as for any release.

The image is built by `deploy/relay/Dockerfile`: static musl binaries on
distroless `static-debian12:nonroot`, for `linux/amd64` and `linux/arm64`,
with the base, user, ports, `/data` volume, entrypoint and environment the Go
image has.

## Going back to the Go relay

Each release also pushes the Go relay as
`ghcr.io/samir2015dzh/aide-relay:v<version>-go` (`deploy/relay/Dockerfile.golang`).
Start it on the same volume with the same settings:

```bash
docker stop aide-relay && docker rm aide-relay
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 \
  -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  ghcr.io/samir2015dzh/aide-relay:v<version>-go
```

Each reads what the other wrote. Without Docker, the last release with a Go
binary is v0.2.41.

## What differs from the Go relay

- **Its own certificate cache.** With `--domain` it keeps Let's Encrypt
  certificates in `/data/acme`, not in Go's cache, so the first start asks for
  a new certificate (TLS-ALPN-01 on port 443; Go also answers HTTP-01 on 80).
  Go's cache is left as it was, for going back.
- **`--debug-addr`** serves `/metrics` (the `aide_*` metrics), not
  `/debug/pprof` or Go's runtime metrics.
- An idle HTTP keep-alive connection is closed after 15 seconds (Go: 2
  minutes). Clients open a new one.

## How it is checked

- CI's `rust` job: `cargo fmt`, `clippy`, `cargo test` (the Go relay's
  samples and the yamux tests against Go), and `cargo deny` for licenses and
  sources (`rust/deny.toml`); the daily `vulnerabilities` job for advisories.
- `rust-image`: the image is built, started, and answers `/healthz`, when
  `rust/` or the files that build it change.
- `e2e` and `upgrade`: the end-to-end suite, the MCP gateway's tests
  (`serve --mcp`) included, and the upgrade from the three latest releases run
  on it.
