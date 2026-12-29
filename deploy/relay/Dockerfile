# aide-relay: self-hosted, untrusted coordinator (README: Run your own server).
#   docker run -d --name aide-relay --restart unless-stopped -p 80:80 -p 443:443 \
#     -v aide-relay:/data -e AIDE_RELAY_DOMAIN=relay.example.com -e AIDE_RELAY_MCP=1 \
#     ghcr.io/samir2015dzh/aide-relay
# Without AIDE_RELAY_DOMAIN it serves plain HTTP on :8080, for a proxy
# that serves HTTPS (then set AIDE_RELAY_PUBLIC_URL). In Rust (工单 #320,
# rust/crates/aide-relay); Dockerfile.golang is the Go one it replaces.
# The volume a Go relay kept opens as it is, and the Go image opens it again
# after (no migration either way). Built on the build platform for each
# target (linux/amd64, linux/arm64): static musl binaries, cross-compiled
# with zig, no emulation.
FROM --platform=$BUILDPLATFORM rust:1.97-bookworm AS build
ARG BUILDARCH TARGETARCH
ARG ZIG=0.17.1
ARG ZIG_SHA256_amd64=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a
ARG ZIG_SHA256_arm64=a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795
RUN set -eu; \
  case "$BUILDARCH" in amd64) za=x86_64 sum=$ZIG_SHA256_amd64 ;; arm64) za=aarch64 sum=$ZIG_SHA256_arm64 ;; *) echo "build platform $BUILDARCH" >&2; exit 1 ;; esac; \
  curl -fsSL -o /tmp/zig.tar.xz "https://ziglang.org/download/$ZIG/zig-$za-linux-$ZIG.tar.xz"; \
  echo "$sum  /tmp/zig.tar.xz" | sha256sum -c -; \
  mkdir /opt/zig && tar -xJf /tmp/zig.tar.xz -C /opt/zig --strip-components=1 && rm /tmp/zig.tar.xz; \
  cargo install --locked cargo-zigbuild@0.25.1; \
  rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
ENV PATH=/opt/zig:$PATH
WORKDIR /src/rust
COPY rust/ ./
RUN set -eu; \
  case "$TARGETARCH" in amd64) t=x86_64-unknown-linux-musl ;; arm64) t=aarch64-unknown-linux-musl ;; *) echo "target $TARGETARCH" >&2; exit 1 ;; esac; \
  cargo zigbuild --release --locked -p aide-relay --target "$t"; \
  mkdir -p /out/bin /out/data && cp "target/$t/release/aide-relay" /out/bin/

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /out/bin/ /usr/local/bin/
# The relay runs as nonroot: a new volume takes this directory's owner.
COPY --from=build --chown=65532:65532 /out/data /data
# docker exec <container> aide-relay setup-code (or mcp-url) finds it too.
ENV AIDE_RELAY_DATA=/data
VOLUME /data
EXPOSE 80 443 8080
ENTRYPOINT ["/usr/local/bin/aide-relay"]
CMD ["serve"]
