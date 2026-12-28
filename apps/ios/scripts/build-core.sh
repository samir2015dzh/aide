#!/usr/bin/env bash
# Builds the owner role (cmd/aide-mobile/android: package aidecore, the same
# core the Android app binds; nothing in it is Android's) as an iOS framework
# with gomobile, for iPhones and the simulator (工单 #232 P2):
#   apps/ios/scripts/build-core.sh   →   apps/ios/build/Aidecore.xcframework
# With AIDE_CORE=rust it builds the same framework from the Rust core
# instead (rust/crates/aide-mobile, 工单 #320 O2): its C interface wrapped in
# the Objective-C names gomobile gives (ios/Aidecore.h), so the app builds
# the same against either; Go stays the default.
# Needs macOS with Xcode; gomobile and gobind come from go.mod's tools. The
# Rust core needs cargo and the targets (rustup target add aarch64-apple-ios
# aarch64-apple-ios-sim x86_64-apple-ios).
# VERSION stamps the version. No build names a server: logging in asks for it.
set -euo pipefail
cd "$(dirname "$0")/../../.."
OUT=apps/ios/build/Aidecore.xcframework
VERSION="${VERSION:-0.0.0-dev}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
rm -rf "$OUT"
mkdir -p "$(dirname "$OUT")"

if [[ "${AIDE_CORE:-go}" == rust ]]; then
  M=rust/crates/aide-mobile
  export IPHONEOS_DEPLOYMENT_TARGET=16.0
  for triple in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    echo "› building the Rust core for $triple"
    AIDE_VERSION="${VERSION#v}" cargo build --manifest-path rust/Cargo.toml --locked --profile mobile \
      -p aide-mobile --lib --target "$triple"
  done
  # One framework a platform: the library and Aidecore.m's wrapper in one
  # static archive, with Aidecore.h and its module.
  framework() { # dir sdk "clang-targets" "rust-libs"
    local fw="$1/Aidecore.framework" sdk="$2" objs=() t
    mkdir -p "$fw/Headers" "$fw/Modules"
    for t in $3; do
      xcrun --sdk "$sdk" clang -c -fobjc-arc -fmodules -O2 -target "$t" -I "$M/include" -I "$M/ios" \
        "$M/ios/Aidecore.m" -o "$1/Aidecore-$t.o"
      objs+=("$1/Aidecore-$t.o")
    done
    lipo -create "${objs[@]}" -output "$1/Aidecore.o"
    lipo -create $4 -output "$1/libaidecore.a"
    libtool -static -o "$fw/Aidecore" "$1/libaidecore.a" "$1/Aidecore.o"
    cp "$M/ios/Aidecore.h" "$fw/Headers/"
    cp "$M/ios/module.modulemap" "$fw/Modules/"
    cat > "$fw/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Aidecore</string>
<key>CFBundleIdentifier</key><string>io.aide.Aidecore</string>
<key>CFBundleName</key><string>Aidecore</string>
<key>CFBundlePackageType</key><string>FMWK</string>
<key>CFBundleShortVersionString</key><string>${VERSION#v}</string>
<key>CFBundleVersion</key><string>${VERSION#v}</string>
<key>MinimumOSVersion</key><string>16.0</string>
</dict></plist>
PLIST
  }
  R=rust/target
  framework "$TMP/ios" iphoneos "arm64-apple-ios16.0" "$R/aarch64-apple-ios/mobile/libaidecore.a"
  framework "$TMP/sim" iphonesimulator "arm64-apple-ios16.0-simulator x86_64-apple-ios16.0-simulator" \
    "$R/aarch64-apple-ios-sim/mobile/libaidecore.a $R/x86_64-apple-ios/mobile/libaidecore.a"
  xcodebuild -create-xcframework -framework "$TMP/ios/Aidecore.framework" -framework "$TMP/sim/Aidecore.framework" -output "$OUT"
  echo "› $OUT (Rust core)"
  exit 0
fi

mkdir -p "$TMP/bin"
# gomobile runs gobind from PATH: the version go.mod names.
go build -o "$TMP/bin/gobind" golang.org/x/mobile/cmd/gobind
go build -o "$TMP/bin/gomobile" golang.org/x/mobile/cmd/gomobile
export PATH="$TMP/bin:$PATH"
echo "› building the core for ios and iossimulator"
gomobile bind -target=ios,iossimulator -iosversion 16.0 \
  -trimpath -ldflags "-s -w -X github.com/samir2015dzh/aide/internal/machine.Version=${VERSION#v}" \
  -o "$OUT" ./cmd/aide-mobile/android
echo "› $OUT"
