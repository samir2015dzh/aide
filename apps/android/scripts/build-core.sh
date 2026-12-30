#!/usr/bin/env bash
# Builds the owner role (rust/crates/aide-mobile, the iPhone's core too) as an
# Android library, for phones (arm64) and the emulator (x86_64):
#   apps/android/scripts/build-core.sh   →   apps/android/build/core/aidecore.aar
# It does nothing when the library is newer than every source file of the
# core (the Gradle build runs it before each build). VERSION stamps the
# version. No build names a server: logging in asks for it (docs/accounts.md).
# Needs ANDROID_HOME (or ANDROID_SDK_ROOT) with an NDK in it, or
# ANDROID_NDK_HOME; cargo, a JDK (javac, jar) and the targets
# (rustup target add aarch64-linux-android x86_64-linux-android).
set -euo pipefail
cd "$(dirname "$0")/../../.."
OUT=apps/android/build/core/aidecore.aar
VERSION="${VERSION:-0.0.0-dev}"
if [[ -f "$OUT" && -z "${FORCE:-}" && -z "$(find rust/crates rust/Cargo.toml rust/Cargo.lock -newer "$OUT" -type f | head -1)" ]]; then
  echo "› aidecore.aar is up to date"
  exit 0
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
# A build that fails leaves no older library to be taken for this one.
rm -f "$OUT"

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
  echo "› building the core for android/$abi"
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
echo "› $OUT"
