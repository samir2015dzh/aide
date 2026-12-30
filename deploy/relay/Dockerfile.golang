# aide-relay, the Go build: what releases carried until v0.2.41, pushed as
# <tag>-go to go back to (docs/rust-relay.md; Dockerfile is the Rust one).
#   docker run -d --name aide-relay --restart unless-stopped -p 80:80 -p 443:443 \
#     -v aide-relay:/data -e AIDE_RELAY_DOMAIN=relay.example.com -e AIDE_RELAY_MCP=1 \
#     ghcr.io/samir2015dzh/aide-relay:v<version>-go
# Without AIDE_RELAY_DOMAIN it serves plain HTTP on :8080, for a proxy
# that serves HTTPS (then set AIDE_RELAY_PUBLIC_URL). Each AIDE_ variable
# is read as AIDE_ too, as containers from before the rename set it.
# Built on the build platform for each target (linux/amd64, linux/arm64).
FROM --platform=$BUILDPLATFORM golang:1.27.5 AS build
ARG TARGETOS TARGETARCH
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
RUN CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH go build -trimpath -ldflags "-s -w" -o /out/bin/aide-relay ./cmd/aide-relay \
  && mkdir /out/data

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
