#!/usr/bin/env bash
# Builds the Rust programs (rust/, 工单 #320) for one system, under the names
# a release has them:
#   VERSION=v0.2.42 scripts/build-programs.sh <linux|darwin|windows> <amd64|arm64> <dir>
# into <dir>: aided and aide (aided-linux-amd64, aided-windows-amd64.exe, …),
# aide-relay for linux, aidedw (aided without a console window) for windows.
#   linux    from any system with zig and cargo-zigbuild: static (musl), so it
#            runs on every distribution
#   darwin   on macOS
#   windows  on Windows (MSVC), needing no runtime installed; or from any
#            system with zig, amd64 only, for a try
# Needs the target: rustup target add <the one named below>.
set -euo pipefail
usage="usage: VERSION=… build-programs.sh <linux|darwin|windows> <amd64|arm64> <dir>"
os="${1:?$usage}" arch="${2:?$usage}" out="${3:?$usage}"
VERSION="${VERSION:?set VERSION}"
mkdir -p "$out" && out="$(cd "$out" && pwd)"
cd "$(dirname "$0")/../rust"
case "$arch" in amd64) cpu=x86_64 ;; arm64) cpu=aarch64 ;; *) echo "$usage" >&2; exit 2 ;; esac
build=(cargo build) exe=""
case "$os" in
  linux) target=$cpu-unknown-linux-musl build=(cargo zigbuild) ;;
  darwin)
    target=$cpu-apple-darwin
    # What the app asks for (apps/desktop/scripts/package-mac.mjs).
    export MACOSX_DEPLOYMENT_TARGET=13.0
    ;;
  windows)
    exe=.exe
    if [[ "$(uname -s)" == MINGW* || "$(uname -s)" == MSYS* ]]; then
      target=$cpu-pc-windows-msvc
      # The C runtime in the programs: a computer may not have it.
      export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static" AWS_LC_SYS_PREBUILT_NASM=1
    else
      target=$cpu-pc-windows-gnu build=(cargo zigbuild)
    fi
    ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
export AIDE_VERSION="${VERSION#v}"
built="${CARGO_TARGET_DIR:-target}/$target/programs"
"${build[@]}" --locked --profile programs --target "$target" -p aide-daemon -p aide --bins
for cmd in aided aide; do cp "$built/$cmd$exe" "$out/$cmd-$os-$arch$exe"; done
if [[ "$os" == linux ]]; then
  # As its image has it (deploy/relay/Dockerfile.rust): fast, not small.
  CARGO_PROFILE_RELEASE_STRIP=true "${build[@]}" --locked --release --target "$target" -p aide-relay
  cp "$(dirname "$built")/release/aide-relay" "$out/aide-relay-$os-$arch"
fi
if [[ "$os" == windows ]]; then
  "${build[@]}" --locked --profile programs --target "$target" -p aide-daemon --bin aided --features windowless
  cp "$built/aided.exe" "$out/aidedw-$os-$arch.exe"
fi
echo "✓ $os/$arch in $out"
