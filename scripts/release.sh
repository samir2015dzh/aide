#!/usr/bin/env bash
# Makes release assets in dist/release: binaries for linux/windows
# on arm64/amd64, their version, a signed checksum list and install.sh with
# the public key. Windows also gets aidedw, aided without a console
# window, which its background service runs (docs/windows.md §4.4).
#   RELEASE_SIGNING_KEY_FILE  path to the ECDSA P-256 private key (PEM)
#   VERSION                   e.g. v0.1.0
#   AIDE_PREBUILT             a folder with the programs for every system, as
#                             scripts/build-programs.sh leaves them: no one
#                             computer builds them all (release.yml does)
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION="${VERSION:?set VERSION}" AIDE_PREBUILT="${AIDE_PREBUILT:?set AIDE_PREBUILT}"
OUT=dist/release
rm -rf "$OUT" && mkdir -p "$OUT"
for f in aided-{linux,darwin}-{amd64,arm64} aide-{linux,darwin}-{amd64,arm64} aide-relay-linux-{amd64,arm64} \
  {aided,aidedw,aide}-windows-{amd64,arm64}.exe; do
  install -m 755 "$AIDE_PREBUILT/$f" "$OUT/$f"
done
# The programs under the names they had before the rename too, the same
# files: installations from before it update by downloading the names they
# know (docs/aide-rename.md; internal/legacy names them for the Go code).
LEGACY=hermesh
for f in "$OUT"/aided-* "$OUT"/aidedw-* "$OUT"/aide-*; do
  b="$(basename "$f")"
  cp "$f" "$OUT/$LEGACY${b#aide}"
done
# The version, signed with the programs, for installed ones to update (docs/machine-updates.md).
printf '%s\n' "${VERSION#v}" > "$OUT/version"
(cd "$OUT" && (command -v sha256sum >/dev/null && sha256sum aide* hermesh* version || shasum -a 256 aide* hermesh* version) > checksums.txt)
openssl dgst -sha256 -sign "${RELEASE_SIGNING_KEY_FILE:?set RELEASE_SIGNING_KEY_FILE}" -out "$OUT/checksums.txt.sig" "$OUT/checksums.txt"
PUBKEY_FILE="${RELEASE_PUBKEY_FILE:-scripts/release-pubkey.pem}"
openssl dgst -sha256 -verify "$PUBKEY_FILE" -signature "$OUT/checksums.txt.sig" "$OUT/checksums.txt"
python3 - "$OUT" "$PUBKEY_FILE" <<'PY'
import sys
pub = open(sys.argv[2]).read().strip()
for name in ("install.sh", "install.ps1"):
    src = open("scripts/" + name).read()
    open(sys.argv[1] + "/" + name, "w").write(src.replace("__AIDE_RELEASE_PUBKEY__", pub))
PY
chmod +x "$OUT/install.sh"
echo "✓ release assets in $OUT"
