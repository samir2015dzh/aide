#!/usr/bin/env python3
"""Unit and end-to-end tests for the relay image release pipeline (work order #237).

Uses only Python's standard library, openssl, curl, and bash/sh so it runs
cleanly in CI and locally without third-party dependencies.
"""

import base64
import hashlib
import http.server
import json
import os
import re
import subprocess
import tempfile
import threading
import unittest
import urllib.parse
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RELEASE_YML = ROOT / ".github" / "workflows" / "release.yml"
PROMOTE_YML = ROOT / ".github" / "workflows" / "promote.yml"
RELAY_IMAGE_YML = ROOT / ".github" / "workflows" / "relay-image.yml"
RELEASE_NOTES_MJS = ROOT / "apps" / "desktop" / "scripts" / "release-notes.mjs"
RELEASE_CHECK = ROOT / "scripts" / "release-check.sh"
CHECK_RELAY_IMAGE = ROOT / "scripts" / "check-relay-image.sh"


def make_index(amd64_digest: str, arm64_digest: str | None = None, *, extra_whitespace: bool = False) -> bytes:
    manifests = [
        {
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": amd64_digest,
            "size": 2935,
            "platform": {"architecture": "amd64", "os": "linux"},
        }
    ]
    if arm64_digest is not None:
        manifests.append(
            {
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": arm64_digest,
                "size": 2935,
                "platform": {"architecture": "arm64", "os": "linux"},
            }
        )
    # Attestation entries (unknown/unknown) are emitted by buildx and must be ignored.
    manifests.append(
        {
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": "sha256:" + "a" * 64,
            "size": 838,
            "platform": {"architecture": "unknown", "os": "unknown"},
        }
    )
    doc = {
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.index.v1+json",
        "manifests": manifests,
    }
    indent = 2 if extra_whitespace else None
    return json.dumps(doc, indent=indent).encode("utf-8")


class MockRegistry:
    """Minimal OCI/GHCR Registry v2 HTTP server for end-to-end tests."""

    def __init__(self):
        self.manifests: dict[tuple[str, str], bytes] = {}
        self.transient_404s: dict[tuple[str, str], int] = {}
        self.allow_anonymous = True
        self.valid_basic: tuple[str, str] | None = None
        self.token_requests: list[dict] = []
        self.manifest_requests: list[dict] = []

        registry = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                pass

            def do_GET(self):
                parsed = urllib.parse.urlsplit(self.path)
                if parsed.path == "/token":
                    qs = urllib.parse.parse_qs(parsed.query)
                    auth = self.headers.get("Authorization", "")
                    registry.token_requests.append({"query": qs, "auth": auth})
                    if auth.startswith("Basic "):
                        decoded = base64.b64decode(auth[6:]).decode("utf-8")
                        user, _, pwd = decoded.partition(":")
                        if registry.valid_basic == (user, pwd):
                            body = json.dumps({"token": "tok-auth"}).encode("utf-8")
                            self.send_response(200)
                            self.send_header("Content-Type", "application/json")
                            self.end_headers()
                            self.wfile.write(body)
                            return
                        self.send_response(403)
                        self.end_headers()
                        return
                    if registry.allow_anonymous:
                        body = json.dumps({"token": "tok-anon"}).encode("utf-8")
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.end_headers()
                        self.wfile.write(body)
                        return
                    self.send_response(401)
                    self.end_headers()
                    return

                m = re.fullmatch(r"/v2/(.+)/manifests/([^/]+)", parsed.path)
                if m:
                    repo, tag = m.group(1), m.group(2)
                    auth = self.headers.get("Authorization", "")
                    accept = self.headers.get("Accept", "")
                    registry.manifest_requests.append({"repo": repo, "tag": tag, "auth": auth, "accept": accept})
                    if auth not in ("Bearer tok-anon", "Bearer tok-auth"):
                        self.send_response(401)
                        self.end_headers()
                        return
                    key = (repo, tag)
                    if registry.transient_404s.get(key, 0) > 0:
                        registry.transient_404s[key] -= 1
                        self.send_response(404)
                        self.end_headers()
                        return
                    body = registry.manifests.get(key)
                    if body is None:
                        self.send_response(404)
                        self.end_headers()
                        return
                    digest = "sha256:" + hashlib.sha256(body).hexdigest()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/vnd.oci.image.index.v1+json")
                    self.send_header("Docker-Content-Digest", digest)
                    self.end_headers()
                    self.wfile.write(body)
                    return

                self.send_response(404)
                self.end_headers()

        self._server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self._server.server_address[1]}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *exc):
        self._server.shutdown()
        self._server.server_close()


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sign_file(key_path: Path, data_path: Path, sig_path: Path) -> None:
    subprocess.run(
        ["openssl", "dgst", "-sha256", "-sign", str(key_path), "-out", str(sig_path), str(data_path)],
        check=True,
        capture_output=True,
    )


def build_fake_release_dir(td: Path, version: str) -> tuple[Path, Path]:
    """Build a complete, cryptographically signed release directory matching release-check.sh."""
    key_path = td / "release.key"
    pub_path = td / "release.pub.pem"
    subprocess.run(
        ["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(key_path)],
        check=True,
        capture_output=True,
    )
    subprocess.run(
        ["openssl", "ec", "-in", str(key_path), "-pubout", "-out", str(pub_path)],
        check=True,
        capture_output=True,
    )
    pub_text = pub_path.read_text(encoding="utf-8").strip()

    rel = td / "release"
    rel.mkdir()
    (rel / "version").write_text(f"{version}\n", encoding="utf-8")

    binaries = [
        "aided-linux-arm64", "aide-linux-arm64", "aide-relay-linux-arm64",
        "aided-linux-amd64", "aide-linux-amd64", "aide-relay-linux-amd64",
        "aided-darwin-arm64", "aide-darwin-arm64",
        "aided-darwin-amd64", "aide-darwin-amd64",
        "aided-windows-arm64.exe", "aidedw-windows-arm64.exe", "aide-windows-arm64.exe",
        "aided-windows-amd64.exe", "aidedw-windows-amd64.exe", "aide-windows-amd64.exe",
    ]
    checksum_lines = [f"{sha256_file(rel / 'version')}  version"]
    for name in binaries:
        p = rel / name
        p.write_bytes(f"fake-{name}-{version}\n".encode("utf-8"))
        checksum_lines.append(f"{sha256_file(p)}  {name}")

    checksums = rel / "checksums.txt"
    checksums.write_text("\n".join(checksum_lines) + "\n", encoding="utf-8")
    sign_file(key_path, checksums, rel / "checksums.txt.sig")

    for installer in ("install.sh", "install.ps1"):
        (rel / installer).write_text(f"# installer\n{pub_text}\n", encoding="utf-8")

    # Windows x64
    (rel / "Aide.ico").write_bytes(b"ico")
    (rel / "Aide-windows-x64-setup.exe").write_bytes(b"win-setup")
    nupkg = rel / "Aide-windows-x64.nupkg"
    nupkg.write_bytes(b"win-nupkg")
    win_feed = rel / "RELEASES-win32-x64.json"
    win_feed.write_text(
        json.dumps(
            {
                "currentRelease": version,
                "url": f"https://github.com/samir2015dzh/aide/releases/download/v{version}/Aide-windows-x64.nupkg",
                "sha256": sha256_file(nupkg),
            },
            indent=2,
        ) + "\n",
        encoding="utf-8",
    )
    sign_file(key_path, win_feed, rel / "RELEASES-win32-x64.json.sig")

    # macOS arm64 + x64
    for arch in ("arm64", "x64"):
        (rel / f"Aide-macos-{arch}.dmg").write_bytes(b"mac-dmg")
        (rel / f"Aide-macos-{arch}.zip").write_bytes(b"mac-zip")
        mac_feed = rel / f"RELEASES-darwin-{arch}.json"
        mac_feed.write_text(
            json.dumps(
                {
                    "currentRelease": version,
                    "url": f"https://github.com/samir2015dzh/aide/releases/download/v{version}/Aide-macos-{arch}.zip",
                },
                indent=2,
            ) + "\n",
            encoding="utf-8",
        )
        sign_file(key_path, mac_feed, rel / f"RELEASES-darwin-{arch}.json.sig")

    # iOS IPA
    with zipfile.ZipFile(rel / f"Aide-{version}.ipa", "w") as zf:
        zf.writestr("Payload/Aide.app/Info.plist", "<plist/>")

    # Android APK + signed feed
    apk = rel / f"Aide-{version}.apk"
    apk.write_bytes(b"android-apk-bytes")
    and_feed = rel / "RELEASES-android.json"
    and_feed.write_text(
        json.dumps(
            {
                "version": version,
                "url": f"https://github.com/samir2015dzh/aide/releases/download/v{version}/Aide-{version}.apk",
                "sha256": sha256_file(apk),
                "size": apk.stat().st_size,
                "releaseUrl": f"https://github.com/samir2015dzh/aide/releases/tag/v{version}",
            },
            indent=2,
        ) + "\n",
        encoding="utf-8",
    )
    sign_file(key_path, and_feed, rel / "RELEASES-android.json.sig")

    return rel, pub_path


class WorkflowContractsTest(unittest.TestCase):
    def test_release_workflow_always_builds_and_checks_relay_image(self):
        text = RELEASE_YML.read_text(encoding="utf-8")
        # Must trigger on v* tag pushes and have no optional relay_image toggle.
        self.assertIn('tags: ["v*"]', text)
        self.assertNotIn("relay_image:", text)
        self.assertNotIn("inputs.relay_image", text)

        # relay-image job must be unconditional (no if: line between relay-image: and next job).
        m = re.search(r"(?m)^  relay-image:\n((?:    .*\n)+)", text)
        self.assertIsNotNone(m, "relay-image job missing in release.yml")
        relay_job = m.group(1)
        self.assertNotRegex(relay_job, r"(?m)^    if:")
        self.assertIn("uses: ./.github/workflows/relay-image.yml", relay_job)
        self.assertIn("version: ${{ github.ref_name }}", relay_job)

        # publish job must depend on relay-image, must not tolerate skipped jobs,
        # and must rely on scripts/release-check.sh's single default deliverables list.
        pm = re.search(r"(?m)^  publish:\n((?:    .*\n)+)", text)
        self.assertIsNotNone(pm, "publish job missing in release.yml")
        publish_job = pm.group(1)
        self.assertIn("relay-image", publish_job)
        self.assertNotIn("!cancelled() && !failure()", publish_job)
        self.assertNotIn("RELEASE_APPS:", publish_job)
        self.assertIn("./scripts/release-check.sh", publish_job)

    def test_promote_workflow_shares_single_default_and_verifies_latest(self):
        text = PROMOTE_YML.read_text(encoding="utf-8")
        # Must not maintain a separate manual relay_image toggle.
        self.assertNotIn("inputs.relay_image", text)
        self.assertNotRegex(text, r"(?m)^      relay_image:")
        # apps defaults to empty so scripts/release-check.sh owns the single default.
        self.assertRegex(text, r'(?ms)^      apps:.*?^        default: ""')
        self.assertIn("./scripts/release-check.sh --has relay-image", text)
        # Owner must be lowercased for GHCR image references.
        self.assertIn('ghcr.io/${OWNER,,}/aide-relay:latest', text)
        self.assertIn('ghcr.io/${OWNER,,}/aide-relay:$TAG', text)
        self.assertIn('./scripts/check-relay-image.sh "${OWNER}/aide-relay" latest "$TAG"', text)

    def test_relay_image_workflow_supports_backfill_dispatch_and_verifies_manifest(self):
        text = RELAY_IMAGE_YML.read_text(encoding="utf-8")
        self.assertRegex(text, r"(?ms)workflow_call:.*?inputs:.*?version:")
        self.assertRegex(text, r"(?ms)workflow_dispatch:.*?inputs:.*?version:")
        self.assertIn('repo="${OWNER,,}/aide-relay"', text)
        self.assertIn('checkout_ref="refs/tags/$VERSION"', text)
        self.assertIn("ref: ${{ steps.tags.outputs.checkout_ref }}", text)
        self.assertIn("https://ghcr.io/v2/${REPO}/manifests/${TAG}", text)

        # Cross-check with release-notes.mjs so the documented image matches release-check.sh default.
        notes_text = RELEASE_NOTES_MJS.read_text(encoding="utf-8")
        self.assertIn("ghcr.io/samir2015dzh/aide-relay:v${version}", notes_text)
        check_text = RELEASE_CHECK.read_text(encoding="utf-8")
        self.assertIn("samir2015dzh/aide-relay", check_text)

    def test_relay_image_tag_validation_script_behavior(self):
        """Run the exact tag-resolution shell block from relay-image.yml across valid/invalid inputs."""
        text = RELAY_IMAGE_YML.read_text(encoding="utf-8")
        m = re.search(r"(?ms)^      - id: tags\n.*?^        run: \|\n((?:^          [^\n]*\n)+)", text)
        self.assertIsNotNone(m, "tags step missing in relay-image.yml")
        script = "\n".join(line[10:] for line in m.group(1).splitlines()) + "\n"

        def run_tags(version: str, owner: str = "Samir2015Dzh"):
            with tempfile.NamedTemporaryFile("r+", encoding="utf-8") as out:
                env = os.environ.copy()
                env.update({"VERSION": version, "OWNER": owner, "GITHUB_OUTPUT": out.name})
                r = subprocess.run(["bash", "-euo", "pipefail", "-c", script], env=env, capture_output=True, text=True)
                out.seek(0)
                return r, out.read()

        # Empty version -> edge from current branch, lowercased owner.
        r, out = run_tags("")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("repo=samir2015dzh/aide-relay\n", out)
        self.assertIn("tag=edge\n", out)
        self.assertIn("checkout_ref=\n", out)
        self.assertIn("ghcr.io/samir2015dzh/aide-relay:edge\n", out)

        # Valid release version -> exact git tag checkout.
        for ver in ("v0.2.25", "v0.2.26-rc.1"):
            r, out = run_tags(ver)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertIn(f"tag={ver}\n", out)
            self.assertIn(f"checkout_ref=refs/tags/{ver}\n", out)
            self.assertIn(f"ghcr.io/samir2015dzh/aide-relay:{ver}\n", out)

        # Invalid versions must be rejected before checkout/push.
        for bad in ("0.2.25", "v", "v0.2.25/../main", "v0.2.25 extra", "edge"):
            r, _ = run_tags(bad)
            self.assertNotEqual(r.returncode, 0, f"expected {bad!r} to fail")

    def test_relay_image_rust_tags(self):
        """The Rust build (工单 #320) goes beside the Go one as <tag>-rust, never as the plain tag."""
        text = RELAY_IMAGE_YML.read_text(encoding="utf-8")
        m = re.search(r"(?ms)^  push-rust:\n.*?^      - id: tags\n.*?^        run: \|\n((?:^          [^\n]*\n)+)", text)
        self.assertIsNotNone(m, "push-rust tags step missing in relay-image.yml")
        self.assertRegex(text, r"(?ms)^  push-rust:\n    runs-on: ubuntu-latest\n    continue-on-error: true\n")
        self.assertIn("file: deploy/relay/Dockerfile.rust", text)
        self.assertTrue((ROOT / "deploy" / "relay" / "Dockerfile.rust").is_file())
        script = "\n".join(line[10:] for line in m.group(1).splitlines()) + "\n"

        def run_tags(version: str):
            with tempfile.NamedTemporaryFile("r+", encoding="utf-8") as out:
                env = os.environ.copy()
                env.update({"VERSION": version, "OWNER": "Samir2015Dzh", "GITHUB_OUTPUT": out.name})
                r = subprocess.run(["bash", "-euo", "pipefail", "-c", script], env=env, capture_output=True, text=True)
                out.seek(0)
                return r, out.read()

        r, out = run_tags("")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("tag=edge-rust\n", out)
        self.assertIn("cache=ghcr.io/samir2015dzh/aide-relay:buildcache-rust\n", out)
        r, out = run_tags("v0.2.42")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("tag=v0.2.42-rust\n", out)
        self.assertIn("checkout_ref=refs/tags/v0.2.42\n", out)
        for bad in ("0.2.25", "v0.2.25/../main"):
            r, _ = run_tags(bad)
            self.assertNotEqual(r.returncode, 0, f"expected {bad!r} to fail")


class CheckRelayImageE2ETest(unittest.TestCase):
    def _run_check(self, reg_url: str, *args: str, extra_env: dict[str, str] | None = None):
        env = os.environ.copy()
        env.update(
            {
                "RELAY_IMAGE_REGISTRY": reg_url,
                "RELAY_IMAGE_SERVICE": "ghcr.io",
                "RELAY_IMAGE_RETRIES": "1",
                "RELAY_IMAGE_RETRY_DELAY": "0",
            }
        )
        env.pop("RELAY_IMAGE_TOKEN", None)
        env.pop("RELAY_IMAGE_USER", None)
        if extra_env:
            env.update(extra_env)
        return subprocess.run([str(CHECK_RELAY_IMAGE), *args], env=env, capture_output=True, text=True)

    def test_manifest_200_multiarch_and_lowercase_owner(self):
        d_amd = "sha256:" + "1" * 64
        d_arm = "sha256:" + "2" * 64
        with MockRegistry() as reg:
            reg.manifests[("samir2015dzh/aide-relay", "v0.2.26")] = make_index(d_amd, d_arm)
            r = self._run_check(reg.url, "Samir2015Dzh/aide-relay", "v0.2.26")
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn("manifest HTTP 200", r.stdout)
            self.assertEqual(reg.manifest_requests[0]["repo"], "samir2015dzh/aide-relay")

    def test_private_auth_and_public_fallback_on_403(self):
        d_amd = "sha256:" + "1" * 64
        d_arm = "sha256:" + "2" * 64
        with MockRegistry() as reg:
            reg.manifests[("samir2015dzh/aide-relay", "v0.2.26")] = make_index(d_amd, d_arm)

            # Private package: anonymous disabled, valid Basic token required.
            reg.allow_anonymous = False
            reg.valid_basic = ("ci-bot", "secret-token")
            r_priv = self._run_check(
                reg.url,
                "samir2015dzh/aide-relay",
                "v0.2.26",
                extra_env={"RELAY_IMAGE_USER": "ci-bot", "RELAY_IMAGE_TOKEN": "secret-token"},
            )
            self.assertEqual(r_priv.returncode, 0, r_priv.stdout + r_priv.stderr)

            # Public package with a bad/unscoped local token (403) falls back cleanly to anonymous.
            reg.allow_anonymous = True
            r_fb = self._run_check(
                reg.url,
                "samir2015dzh/aide-relay",
                "v0.2.26",
                extra_env={"RELAY_IMAGE_USER": "nobody", "RELAY_IMAGE_TOKEN": "bad-token"},
            )
            self.assertEqual(r_fb.returncode, 0, r_fb.stdout + r_fb.stderr)

    def test_missing_tag_and_missing_platform_and_retry(self):
        d_amd = "sha256:" + "1" * 64
        d_arm = "sha256:" + "2" * 64
        with MockRegistry() as reg:
            # 404 fails clearly.
            r404 = self._run_check(reg.url, "samir2015dzh/aide-relay", "v0.2.26")
            self.assertNotEqual(r404.returncode, 0)
            self.assertIn("HTTP 404", r404.stderr)

            # Missing linux/arm64 fails clearly.
            reg.manifests[("samir2015dzh/aide-relay", "v0.2.26")] = make_index(d_amd, None)
            r_arch = self._run_check(reg.url, "samir2015dzh/aide-relay", "v0.2.26")
            self.assertNotEqual(r_arch.returncode, 0)
            self.assertIn("linux/arm64", r_arch.stderr)

            # Transient 404 succeeds on retry.
            reg.manifests[("samir2015dzh/aide-relay", "v0.2.26")] = make_index(d_amd, d_arm)
            reg.transient_404s[("samir2015dzh/aide-relay", "v0.2.26")] = 1
            r_retry = self._run_check(
                reg.url,
                "samir2015dzh/aide-relay",
                "v0.2.26",
                extra_env={"RELAY_IMAGE_RETRIES": "2", "RELAY_IMAGE_RETRY_DELAY": "0"},
            )
            self.assertEqual(r_retry.returncode, 0, r_retry.stdout + r_retry.stderr)

    def test_latest_matches_version_even_with_reformatted_index(self):
        d_amd_new = "sha256:" + "3" * 64
        d_arm_new = "sha256:" + "4" * 64
        d_amd_old = "sha256:" + "5" * 64
        d_arm_old = "sha256:" + "6" * 64
        with MockRegistry() as reg:
            reg.manifests[("samir2015dzh/aide-relay", "v0.2.26")] = make_index(d_amd_new, d_arm_new, extra_whitespace=False)
            # imagetools create may re-serialize outer index JSON while preserving platform digests.
            reg.manifests[("samir2015dzh/aide-relay", "latest")] = make_index(d_amd_new, d_arm_new, extra_whitespace=True)

            r_ok = self._run_check(reg.url, "samir2015dzh/aide-relay", "latest", "v0.2.26")
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
            self.assertIn("matches v0.2.26", r_ok.stdout)

            # Stale latest must fail.
            reg.manifests[("samir2015dzh/aide-relay", "latest")] = make_index(d_amd_old, d_arm_old)
            r_stale = self._run_check(reg.url, "samir2015dzh/aide-relay", "latest", "v0.2.26")
            self.assertNotEqual(r_stale.returncode, 0)
            self.assertIn("does not match v0.2.26", r_stale.stderr)


class ReleaseCheckE2ETest(unittest.TestCase):
    def test_release_check_has_query_and_end_to_end_gate(self):
        # Default includes relay-image (both unset and empty string).
        for apps_val in (None, ""):
            env = os.environ.copy()
            if apps_val is None:
                env.pop("RELEASE_APPS", None)
            else:
                env["RELEASE_APPS"] = apps_val
            r = subprocess.run([str(RELEASE_CHECK), "--has", "relay-image"], env=env, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f"expected relay-image in default (RELEASE_APPS={apps_val!r})")

        # Historical override without relay-image returns non-zero.
        env_old = os.environ.copy()
        env_old["RELEASE_APPS"] = "win32-x64 android"
        r_old = subprocess.run([str(RELEASE_CHECK), "--has", "relay-image"], env=env_old, capture_output=True, text=True)
        self.assertNotEqual(r_old.returncode, 0)

        version = "0.9.9"
        with tempfile.TemporaryDirectory() as td_str, MockRegistry() as reg:
            rel_dir, pub_path = build_fake_release_dir(Path(td_str), version)

            base_env = os.environ.copy()
            base_env.pop("RELEASE_APPS", None)
            base_env.update(
                {
                    "RELEASE_PUBKEY_FILE": str(pub_path),
                    "RELEASE_IMAGE_REPO": "samir2015dzh/aide-relay",
                    "RELAY_IMAGE_REGISTRY": reg.url,
                    "RELAY_IMAGE_SERVICE": "ghcr.io",
                    "RELAY_IMAGE_RETRIES": "1",
                    "RELAY_IMAGE_RETRY_DELAY": "0",
                }
            )

            # 1. Missing relay image MUST block release-check under default deliverables.
            r_missing = subprocess.run(
                [str(RELEASE_CHECK), str(rel_dir), f"v{version}"],
                env=base_env,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(r_missing.returncode, 0)
            self.assertIn("HTTP 404", r_missing.stderr)
            self.assertIn(f"relay-image.yml -f version=v{version}", r_missing.stderr)

            # 2. Historical override without relay-image passes even when GHCR tag is absent.
            env_legacy = base_env.copy()
            env_legacy["RELEASE_APPS"] = "win32-x64 android"
            r_legacy = subprocess.run(
                [str(RELEASE_CHECK), str(rel_dir), f"v{version}"],
                env=env_legacy,
                capture_output=True,
                text=True,
            )
            self.assertEqual(r_legacy.returncode, 0, r_legacy.stdout + r_legacy.stderr)

            # 3. With GHCR manifest 200 (linux/amd64 + linux/arm64), default release-check passes.
            reg.manifests[("samir2015dzh/aide-relay", f"v{version}")] = make_index(
                "sha256:" + "7" * 64,
                "sha256:" + "8" * 64,
            )
            r_pass = subprocess.run(
                [str(RELEASE_CHECK), str(rel_dir), f"v{version}"],
                env=base_env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(r_pass.returncode, 0, r_pass.stdout + r_pass.stderr)
            self.assertIn(f"✓ release v{version} is complete", r_pass.stdout)


if __name__ == "__main__":
    unittest.main()
