#!/bin/sh
# Checks that a release's files are all there and right, before anyone can
# install them: every program in the signed checksum list (signed by the
# release key, each hash matching), the version, install.sh and install.ps1
# with the key, the Mac app with feeds naming this version's zip, and the
# Windows app with signed feeds naming this version's package, and the
# Android app with its signed feed naming this version's APK. The release
# workflow runs it on the draft before publishing, and again on the
# published files before promoting (docs/development.md, Releasing).
#   scripts/release-check.sh <dir> <version, with or without v>
#   scripts/release-check.sh --has <item>
#   RELEASE_PUBKEY_FILE  the public key (default scripts/release-pubkey.pem)
#   RELEASE_APPS         the deliverables this release has; single default for
#                        both release.yml and promote.yml:
#                        "win32-x64 darwin-arm64 darwin-x64 ios android relay-image"
#                        (override only for older releases missing some items)
#   RELEASE_IMAGE_REPO   GHCR owner/repo to verify when relay-image is included
#                        (default samir2015dzh/aide-relay)
set -eu
DEFAULT_APPS="win32-x64 darwin-arm64 darwin-x64 ios android relay-image"
APPS="${RELEASE_APPS:-$DEFAULT_APPS}"
has() { case " $APPS " in *" $1 "*) return 0 ;; esac; return 1; }

if [ "${1:-}" = "--has" ]; then
  has "${2:?usage: release-check.sh --has <item>}"
  exit $?
fi

DIR="${1:?usage: release-check.sh <dir> <version>}"
VERSION="${2:?usage: release-check.sh <dir> <version>}"
VERSION="${VERSION#v}"
PUB="${RELEASE_PUBKEY_FILE:-$(dirname "$0")/release-pubkey.pem}"

fail() { echo "release check: $*" >&2; exit 1; }
need() { [ -s "$DIR/$1" ] || fail "$1 is missing"; }

for f in checksums.txt checksums.txt.sig version install.sh install.ps1; do need "$f"; done
openssl dgst -sha256 -verify "$PUB" -signature "$DIR/checksums.txt.sig" "$DIR/checksums.txt" >/dev/null 2>&1 \
  || fail "checksums.txt is not signed by the release key"
[ "$(cat "$DIR/version")" = "$VERSION" ] || fail "version says $(cat "$DIR/version"), not $VERSION"
grep -q '  version$' "$DIR/checksums.txt" || fail "version is not in checksums.txt"
for os in linux; do
  for arch in arm64 amd64; do
    for cmd in aided aide aide-relay; do
      need "$cmd-$os-$arch"
      grep -q "  $cmd-$os-$arch\$" "$DIR/checksums.txt" || fail "$cmd-$os-$arch is not in checksums.txt"
    done
  done
done
for arch in arm64 amd64; do
  for cmd in aided aide; do
    need "$cmd-darwin-$arch"
    grep -q "  $cmd-darwin-$arch\$" "$DIR/checksums.txt" || fail "$cmd-darwin-$arch is not in checksums.txt"
  done
done
for arch in arm64 amd64; do
  for cmd in aided aidedw aide; do
    need "$cmd-windows-$arch.exe"
    grep -q "  $cmd-windows-$arch.exe\$" "$DIR/checksums.txt" || fail "$cmd-windows-$arch.exe is not in checksums.txt"
  done
done
if command -v sha256sum >/dev/null; then sum="sha256sum"; else sum="shasum -a 256"; fi
(cd "$DIR" && $sum -c checksums.txt) >/dev/null 2>&1 || fail "a file does not match checksums.txt"
for f in install.sh install.ps1; do
  ! grep -q __AIDE_RELEASE_PUBKEY__ "$DIR/$f" || fail "$f has no release key"
  grep -qF "$(sed -n 2p "$PUB")" "$DIR/$f" || fail "$f has another key than the release key"
done
if has win32-arm64 || has win32-x64; then need Aide.ico; fi
for arch in arm64 x64; do
  has "win32-$arch" || continue
  need "Aide-windows-$arch-setup.exe"
  need "Aide-windows-$arch.nupkg"
  feed="$DIR/RELEASES-win32-$arch.json"
  need "RELEASES-win32-$arch.json"
  need "RELEASES-win32-$arch.json.sig"
  openssl dgst -sha256 -verify "$PUB" -signature "$feed.sig" "$feed" >/dev/null 2>&1 || fail "RELEASES-win32-$arch.json is not signed by the release key"
  grep -q "\"currentRelease\": \"$VERSION\"" "$feed" || fail "RELEASES-win32-$arch.json is not for $VERSION"
  grep -q "/releases/download/v$VERSION/Aide-windows-$arch.nupkg\"" "$feed" || fail "RELEASES-win32-$arch.json names another package"
  grep -q "\"sha256\": \"$($sum "$DIR/Aide-windows-$arch.nupkg" | cut -d' ' -f1)\"" "$feed" || fail "Aide-windows-$arch.nupkg is not the package RELEASES-win32-$arch.json names"
done
for arch in arm64 x64; do
  has "darwin-$arch" || continue
  feed="$DIR/RELEASES-darwin-$arch.json"
  need "Aide-macos-$arch.dmg"
  need "Aide-macos-$arch.zip"
  need "RELEASES-darwin-$arch.json"
  need "RELEASES-darwin-$arch.json.sig"
  openssl dgst -sha256 -verify "$PUB" -signature "$feed.sig" "$feed" >/dev/null 2>&1 || fail "RELEASES-darwin-$arch.json is not signed by the release key"
  grep -q "\"currentRelease\": \"$VERSION\"" "$feed" || fail "RELEASES-darwin-$arch.json is not for $VERSION"
  grep -q "/releases/download/v$VERSION/Aide-macos-$arch.zip\"" "$feed" || fail "RELEASES-darwin-$arch.json names another zip"
done
if has ios; then
  need "Aide-$VERSION.ipa"
  unzip -l "$DIR/Aide-$VERSION.ipa" | grep -q 'Payload/Aide.app/Info.plist' || fail "Aide-$VERSION.ipa has no Aide.app"
fi
if has android; then
  apk="Aide-$VERSION.apk"
  feed="$DIR/RELEASES-android.json"
  need "$apk"
  need RELEASES-android.json
  need RELEASES-android.json.sig
  openssl dgst -sha256 -verify "$PUB" -signature "$feed.sig" "$feed" >/dev/null 2>&1 || fail "RELEASES-android.json is not signed by the release key"
  grep -q "\"version\": \"$VERSION\"" "$feed" || fail "RELEASES-android.json is not for $VERSION"
  grep -q "/releases/download/v$VERSION/$apk\"" "$feed" || fail "RELEASES-android.json names another APK"
  grep -q "\"sha256\": \"$($sum "$DIR/$apk" | cut -d' ' -f1)\"" "$feed" || fail "$apk is not the APK RELEASES-android.json names"
  grep -q "\"size\": $(wc -c < "$DIR/$apk" | tr -d ' ')," "$feed" || fail "$apk is not the size RELEASES-android.json names"
fi
if has relay-image; then
  IMAGE_REPO="${RELEASE_IMAGE_REPO:-samir2015dzh/aide-relay}"
  "$(dirname "$0")/check-relay-image.sh" "$IMAGE_REPO" "v$VERSION" \
    || fail "relay image ghcr.io/$IMAGE_REPO:v$VERSION is missing or incomplete (run relay-image.yml -f version=v$VERSION to backfill)"
fi
echo "✓ release v$VERSION is complete"
