#!/usr/bin/env bash
# Builds the owner role (cmd/aide-mobile/android: package aidecore, the same
# core the Android app binds; nothing in it is Android's) as an iOS framework
# with gomobile, for iPhones and the simulator (工单 #232 P2):
#   apps/ios/scripts/build-core.sh   →   apps/ios/build/Aidecore.xcframework
# Needs macOS with Xcode; gomobile and gobind come from go.mod's tools.
# VERSION stamps the version. No build names a server: logging in asks for it.
set -euo pipefail
cd "$(dirname "$0")/../../.."
OUT=apps/ios/build/Aidecore.xcframework
VERSION="${VERSION:-0.0.0-dev}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin"
# gomobile runs gobind from PATH: the version go.mod names.
go build -o "$TMP/bin/gobind" golang.org/x/mobile/cmd/gobind
go build -o "$TMP/bin/gomobile" golang.org/x/mobile/cmd/gomobile
export PATH="$TMP/bin:$PATH"
rm -rf "$OUT"
mkdir -p "$(dirname "$OUT")"
echo "› building the core for ios and iossimulator"
gomobile bind -target=ios,iossimulator -iosversion 16.0 \
  -trimpath -ldflags "-s -w -X github.com/samir2015dzh/aide/internal/machine.Version=${VERSION#v}" \
  -o "$OUT" ./cmd/aide-mobile/android
echo "› $OUT"
