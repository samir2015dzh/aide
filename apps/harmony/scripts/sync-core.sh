#!/usr/bin/env bash
# Copies the owner role (packages/owner-ts/src) into the app as entry/src/main/ets/core, where its pages import it
# from: a HarmonyOS module builds only what is under it. Run before a build (DevEco Studio or hvigorw); the copy is
# not committed (.gitignore).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
src="$here/../../packages/owner-ts/src"
dst="$here/entry/src/main/ets/core"
rm -rf "$dst"
mkdir -p "$dst"
cp -R "$src/." "$dst/"
echo "owner role copied to entry/src/main/ets/core"
