#!/usr/bin/env bash
# Checks that a relay container image tag exists on GHCR (HTTP 200 manifest)
# and covers the expected target platforms (linux/amd64, linux/arm64).
# Optionally checks that it matches another tag's per-platform digests
# (used by promote.yml to verify :latest points to :<version>).
#
#   scripts/check-relay-image.sh <owner/repo> <tag> [matches-tag]
#
# Environment:
#   RELAY_IMAGE_REGISTRY     registry origin (default https://ghcr.io)
#   RELAY_IMAGE_SERVICE      token service name (default ghcr.io)
#   RELAY_IMAGE_TOKEN        optional bearer/PAT/GITHUB_TOKEN for private packages
#   RELAY_IMAGE_USER         username for RELAY_IMAGE_TOKEN (default x-access-token)
#   RELAY_IMAGE_PLATFORMS    space-separated required os/arch list
#                            (default "linux/amd64 linux/arm64"; empty skips)
#   RELAY_IMAGE_RETRIES      manifest fetch attempts (default 3)
#   RELAY_IMAGE_RETRY_DELAY  seconds between retries (default 2)
set -euo pipefail

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
  echo "usage: $0 <owner/repo> <tag> [matches-tag]" >&2
  exit 2
fi

REPO="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')"
TAG="$2"
MATCH_TAG="${3:-}"

REGISTRY="${RELAY_IMAGE_REGISTRY:-https://ghcr.io}"
REGISTRY="${REGISTRY%/}"
SERVICE="${RELAY_IMAGE_SERVICE:-ghcr.io}"
PLATFORMS="${RELAY_IMAGE_PLATFORMS-linux/amd64 linux/arm64}"
RETRIES="${RELAY_IMAGE_RETRIES:-3}"
RETRY_DELAY="${RELAY_IMAGE_RETRY_DELAY:-2}"

ACCEPT="application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json"

fail() {
  echo "relay image check: $*" >&2
  exit 1
}

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

fetch_token() {
  local url="${REGISTRY}/token?scope=repository:${REPO}:pull&service=${SERVICE}"
  local raw=""
  if [ -n "${RELAY_IMAGE_TOKEN:-}" ]; then
    raw="$(curl -fsSL --connect-timeout 10 --max-time 30 \
      -u "${RELAY_IMAGE_USER:-x-access-token}:${RELAY_IMAGE_TOKEN}" \
      "$url" 2>/dev/null || true)"
  fi
  if [ -z "$raw" ]; then
    raw="$(curl -fsSL --connect-timeout 10 --max-time 30 "$url" 2>/dev/null || true)"
  fi
  [ -n "$raw" ] || fail "failed to obtain pull token from ${REGISTRY} for ${REPO}"
  printf '%s' "$raw" | python3 -c '
import json, sys
data = json.load(sys.stdin)
tok = data.get("token") or data.get("access_token") or ""
if not isinstance(tok, str) or not tok:
    sys.exit(1)
sys.stdout.write(tok)
' || fail "registry token response for ${REPO} contained no token"
}

TOKEN="$(fetch_token)"

fetch_manifest() {
  local tag="$1"
  local body_file="$2"
  local hdr_file="$3"
  local code="000"
  local attempt=1
  while [ "$attempt" -le "$RETRIES" ]; do
    code="$(curl -sS --connect-timeout 10 --max-time 30 \
      -D "$hdr_file" -o "$body_file" -w '%{http_code}' \
      -H "Authorization: Bearer ${TOKEN}" \
      -H "Accept: ${ACCEPT}" \
      "${REGISTRY}/v2/${REPO}/manifests/${tag}" || true)"
    if [ "$code" = "200" ]; then
      return 0
    fi
    if [ "$attempt" -lt "$RETRIES" ]; then
      sleep "$RETRY_DELAY"
    fi
    attempt=$((attempt + 1))
  done
  fail "${REGISTRY#https://}/${REPO}:${tag} manifest returned HTTP ${code} (expected 200)"
}

fetch_manifest "$TAG" "$TMP_DIR/target.json" "$TMP_DIR/target.hdr"
if [ -n "$MATCH_TAG" ]; then
  fetch_manifest "$MATCH_TAG" "$TMP_DIR/match.json" "$TMP_DIR/match.hdr"
fi

python3 - "$TMP_DIR/target.json" "$TMP_DIR/target.hdr" "$TAG" "$PLATFORMS" "${MATCH_TAG}" "$TMP_DIR/match.json" "$TMP_DIR/match.hdr" <<'PY'
import json
import sys

target_path, target_hdr, tag, platforms_raw, match_tag, match_path, match_hdr = sys.argv[1:8]
required = [p for p in platforms_raw.split() if p]


def header_digest(hdr_path: str) -> str:
    digest = ""
    with open(hdr_path, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            if line.lower().startswith("docker-content-digest:"):
                digest = line.split(":", 1)[1].strip()
    return digest


def extract_platforms(body_path: str, hdr_path: str, label: str):
    try:
        with open(body_path, "r", encoding="utf-8") as f:
            doc = json.load(f)
    except Exception as exc:
        sys.exit(f"relay image check: {label} returned invalid manifest JSON: {exc}")
    if not isinstance(doc, dict):
        sys.exit(f"relay image check: {label} manifest is not a JSON object")
    manifests = doc.get("manifests")
    if isinstance(manifests, list):
        found = {}
        for entry in manifests:
            if not isinstance(entry, dict):
                continue
            plat = entry.get("platform") or {}
            os_name = plat.get("os")
            arch = plat.get("architecture")
            digest = entry.get("digest")
            if not os_name or not arch or os_name == "unknown" or arch == "unknown":
                continue
            if isinstance(digest, str) and digest:
                found[f"{os_name}/{arch}"] = digest
        missing = [p for p in required if p not in found]
        if missing:
            sys.exit(f"relay image check: {label} manifest index is missing platforms: {', '.join(missing)}")
        return ("index", found)
    if required:
        sys.exit(
            f"relay image check: {label} is not a multi-arch manifest index "
            f"(required: {', '.join(required)})"
        )
    return ("single", {"digest": header_digest(hdr_path)})


t_kind, t_map = extract_platforms(target_path, target_hdr, tag)
if match_tag:
    m_kind, m_map = extract_platforms(match_path, match_hdr, match_tag)
    if t_kind != m_kind:
        sys.exit(f"relay image check: {tag} ({t_kind}) does not match {match_tag} ({m_kind})")
    keys = required if (t_kind == "index" and required) else sorted(set(t_map) | set(m_map))
    for k in keys:
        if t_map.get(k) != m_map.get(k) or not t_map.get(k):
            sys.exit(
                f"relay image check: {tag} does not match {match_tag} for {k}: "
                f"{t_map.get(k)!r} != {m_map.get(k)!r}"
            )
PY

if [ -n "$MATCH_TAG" ]; then
  echo "✓ ${REGISTRY#https://}/${REPO}:${TAG} manifest HTTP 200 (matches ${MATCH_TAG}${PLATFORMS:+; $PLATFORMS})"
else
  echo "✓ ${REGISTRY#https://}/${REPO}:${TAG} manifest HTTP 200${PLATFORMS:+ ($PLATFORMS)}"
fi
