#!/usr/bin/env bash
# Build the owner role (cmd/aide-mobile/android, the iPhone's core) as an
# Android library with gomobile, for phones (arm64) and the emulator (x86_64):
#   apps/android/scripts/build-core.sh   →   apps/android/build/core/aidecore.aar
# With AIDE_CORE=rust it builds the same library from the Rust core instead
# (rust/crates/aide-mobile, 工单 #320 O2): the same Java names, so the app
# builds the same against either; Go stays the default. The Gradle build
# passes AIDE_CORE through (AIDE_CORE=rust ./gradlew assembleDebug).
# It does nothing when the library is newer than every source file of its
# core and was built from the same core (the Gradle build runs it before
# each build). VERSION stamps the version.
# No build names a server: logging in asks for it (docs/accounts.md).
# Needs ANDROID_HOME (or ANDROID_SDK_ROOT) with an NDK in it, or
# ANDROID_NDK_HOME; gomobile and gobind come from go.mod's tools. The Rust
# core needs cargo, a JDK (javac, jar) and the targets
# (rustup target add aarch64-linux-android x86_64-linux-android).
set -euo pipefail
cd "$(dirname "$0")/../../.."
OUT=apps/android/build/core/aidecore.aar
VERSION="${VERSION:-0.0.0-dev}"
CORE="${AIDE_CORE:-go}"
case "$CORE" in
  go|rust) ;;
  *)
    echo "build-core.sh: AIDE_CORE is go or rust, not $CORE" >&2
    exit 1
    ;;
esac
# Which core the library there was built from (none written: Go's).
STAMP="${OUT%.aar}.core"
if [[ -f "$OUT" && -z "${FORCE:-}" && "$(cat "$STAMP" 2>/dev/null || echo go)" == "$CORE" ]]; then
  if [[ "$CORE" == go ]]; then
    newer="$(find cmd internal pkg gen go.mod go.sum -newer "$OUT" -name '*.go' -o -newer "$OUT" -name 'go.*' | head -1)"
  else
    newer="$(find rust/crates rust/Cargo.toml rust/Cargo.lock -newer "$OUT" -type f | head -1)"
  fi
  if [[ -z "$newer" ]]; then
    echo "› aidecore.aar is up to date ($CORE core)"
    exit 0
  fi
fi
export ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [[ -z "$ANDROID_HOME" ]]; then
  echo "build-core.sh: set ANDROID_HOME to the Android SDK" >&2
  exit 1
fi
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
  ANDROID_NDK_HOME="$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)"
  export ANDROID_NDK_HOME
fi
if [[ ! -d "$ANDROID_NDK_HOME" ]]; then
  echo "build-core.sh: no NDK (sdkmanager \"ndk;27.3.13750724\", or set ANDROID_NDK_HOME)" >&2
  exit 1
fi
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
EXE=""
case "$(uname -s 2>/dev/null || true)" in
  MINGW*|MSYS*|CYGWIN*)
    EXE=".exe"
    ;;
esac
mkdir -p "$(dirname "$OUT")"
# A build that fails leaves no library to be taken for the other core's.
rm -f "$OUT" "$STAMP"

if [[ "$CORE" == rust ]]; then
  # The NDK's clang for API 30 links each target; the C the core builds
  # (SQLite, aws-lc) compiles with it too. 16 KB pages, as Android 15 asks.
  case "$(uname -s 2>/dev/null || true)" in
    Linux*) NDK_HOST=linux-x86_64 ;;
    Darwin*) NDK_HOST=darwin-x86_64 ;;
    *) NDK_HOST=windows-x86_64 ;;
  esac
  TC="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$NDK_HOST/bin"
  CLANG_EXT=""
  [[ -n "$EXE" ]] && CLANG_EXT=".cmd"
  mkdir -p "$TMP/aar/jni" "$TMP/aar/res" "$TMP/classes"
  for pair in arm64-v8a:aarch64-linux-android x86_64:x86_64-linux-android; do
    abi="${pair%%:*}"
    triple="${pair#*:}"
    var="$(echo "$triple" | tr 'a-z-' 'A-Z_')"
    clang="$TC/${triple}30-clang$CLANG_EXT"
    if [[ ! -x "$clang" && ! -f "$clang" ]]; then
      echo "build-core.sh: no $clang in the NDK" >&2
      exit 1
    fi
    export "CC_${triple//-/_}=$clang" "AR_${triple//-/_}=$TC/llvm-ar$EXE"
    export "CARGO_TARGET_${var}_LINKER=$clang" "CARGO_TARGET_${var}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"
    echo "› building the Rust core for android/$abi"
    AIDE_VERSION="${VERSION#v}" cargo build --manifest-path rust/Cargo.toml --locked --profile mobile \
      -p aide-mobile --lib --target "$triple"
    mkdir -p "$TMP/aar/jni/$abi"
    cp "rust/target/$triple/mobile/libaidecore.so" "$TMP/aar/jni/$abi/"
  done
  javac --release 11 -nowarn -d "$TMP/classes" rust/crates/aide-mobile/android/java/io/aide/android/aidecore/*.java
  jar cf "$TMP/aar/classes.jar" -C "$TMP/classes" .
  cat > "$TMP/aar/AndroidManifest.xml" <<'XML'
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="io.aide.android.aidecore">
<uses-sdk android:minSdkVersion="30"/></manifest>
XML
  echo '-keep class io.aide.android.** { *; }' > "$TMP/aar/proguard.txt"
  : > "$TMP/aar/R.txt"
  jar cfM "$OUT" -C "$TMP/aar" .
  echo rust > "$STAMP"
  echo "› $OUT (Rust core)"
  exit 0
fi

mkdir -p "$TMP/bin"
BIN_OUT="$TMP/bin"
if [[ -n "$EXE" ]] && command -v cygpath >/dev/null 2>&1; then
  BIN_OUT="$(cygpath -m "$TMP/bin")"
fi
# gomobile runs gobind from PATH: the version go.mod names.
go build -o "$BIN_OUT/gobind$EXE" golang.org/x/mobile/cmd/gobind
go build -o "$BIN_OUT/gomobile$EXE" golang.org/x/mobile/cmd/gomobile
export PATH="$TMP/bin:$PATH"
echo "› building the core for android/arm64 and android/amd64"
gomobile bind -target=android/arm64,android/amd64 -androidapi 30 -javapkg io.aide.android \
  -trimpath -ldflags "-s -w -X github.com/samir2015dzh/aide/internal/machine.Version=${VERSION#v}" \
  -o "$OUT" ./cmd/aide-mobile/android
rm -f "${OUT%.aar}-sources.jar"
echo "› $OUT"
