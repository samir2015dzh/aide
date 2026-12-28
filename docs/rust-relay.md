# The Rust relay (trial)

`rust/` holds a second implementation of `aide-relay`, in Rust, speaking the
same protocol and keeping the same data directory as the Go one in
`cmd/aide-relay` (工单 #320). It is on trial: the Go relay stays the default,
and the image `latest` stays Go's.

## Running it

Each release pushes `ghcr.io/samir2015dzh/aide-relay:v<version>-rust` beside
`:v<version>`, and `relay-image.yml` run by hand pushes `:edge-rust`. Both are
`linux/amd64` and `linux/arm64`, built by `deploy/relay/Dockerfile.rust`
(static musl binaries on distroless `static-debian12:nonroot`, the same base,
user, ports, `/data` volume, entrypoint and environment as the Go image).

To try it on a server that runs the Go image, stop the container and start the
Rust image on the same volume with the same settings:

```bash
docker stop aide-relay && docker rm aide-relay
docker run -d --name aide-relay --restart unless-stopped \
  -p 80:80 -p 443:443 \
  -v aide-relay:/data \
  -e AIDE_RELAY_DOMAIN=relay.example.com \
  ghcr.io/samir2015dzh/aide-relay:v<version>-rust
```

Going back is the same with the Go image: each reads what the other wrote
(upgrades from earlier Go releases, and back, were run when it was tested).

## What it does not do

- **No MCP gateway.** `serve --mcp` and `AIDE_RELAY_MCP=1` are refused with an
  error. A server with the MCP gateway on keeps the Go image.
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
- `rust-e2e`, daily: the whole end-to-end suite with Go's `aided` and `aide`
  and the Rust `aide-relay`, but for the tests that need `serve --mcp`.
