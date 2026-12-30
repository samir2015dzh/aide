#!/usr/bin/env bash
# On a Linux CI runner: Rust with the static Linux targets, and zig and
# cargo-zigbuild as deploy/relay/Dockerfile has them, for
# scripts/build-programs.sh linux.
set -euo pipefail
cd "$(dirname "$0")/.."
rustup toolchain install stable --profile minimal && rustup default stable
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
v=$(sed -n 's/^ARG ZIG=//p' deploy/relay/Dockerfile) sum=$(sed -n 's/^ARG ZIG_SHA256_amd64=//p' deploy/relay/Dockerfile)
curl -fsSL -o "$RUNNER_TEMP/zig.tar.xz" "https://ziglang.org/download/$v/zig-x86_64-linux-$v.tar.xz"
echo "$sum  $RUNNER_TEMP/zig.tar.xz" | sha256sum -c -
mkdir "$RUNNER_TEMP/zig" && tar -xJf "$RUNNER_TEMP/zig.tar.xz" -C "$RUNNER_TEMP/zig" --strip-components=1
echo "$RUNNER_TEMP/zig" >> "$GITHUB_PATH"
cargo install --locked "$(grep -o 'cargo-zigbuild@[0-9.]*' deploy/relay/Dockerfile)"
