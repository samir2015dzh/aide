#!/usr/bin/env python3
"""What a pull request's Linux line runs (work order #33).

    ci_select.py --base origin/main [--event pull_request]

Anything but a pull request runs everything (main's pushes, the daily run, a
run by hand). A pull request runs everything too when it touches the build,
CI, the scripts or the protocol, or a file this script cannot place. When in
doubt it runs more, never less.

It prints what it chose and why, and writes for the workflow, in
$GITHUB_OUTPUT: mode (full, selective, docs: nothing the Linux line tests
changed), e2e (whether the end-to-end suite runs) and rust (whether the
relay's image is built and the Rust crates are tested on Windows); and the
same report to $GITHUB_STEP_SUMMARY.
"""

import argparse
import os
import subprocess

FULL_FILES = {"Makefile", "buf.yaml", "buf.gen.yaml"}
FULL_PREFIXES = (".github/", "scripts/", "deploy/", "proto/")
# No test of the Linux line reads these.
QUIET_PREFIXES = ("docs/", "assets/",
                  "apps/android/", "apps/ios/", "apps/harmony/", "packages/owner-ts/")  # workflows of their own
QUIET_FILES = {"LICENSE", ".gitignore"}
# The relay, aided and aide, and the end-to-end suite that runs them.
RUST_PREFIX = "rust/"
# The desktop app, the DSH bridge and what they share, which the end-to-end
# suite reads.
E2E_READS_PREFIXES = ("apps/", "packages/")
E2E_READS_FILES = {"package.json", "pnpm-lock.yaml", "pnpm-workspace.yaml", "tsconfig.base.json"}


def choose(files):
    """mode, e2e, rust and why, for the files a pull request changes."""
    full, rust, reads, quiet = [], [], [], []
    for f in files:
        if f.startswith(RUST_PREFIX) and not f.endswith(".md"):
            rust.append(f)
        elif f in FULL_FILES or f.startswith(FULL_PREFIXES):
            full.append(f + " (build, CI, scripts or protocol)")
        elif f in QUIET_FILES or f.startswith(QUIET_PREFIXES) or f.endswith(".md"):
            quiet.append(f)
        elif f in E2E_READS_FILES or f.startswith(E2E_READS_PREFIXES):
            reads.append(f)
        else:
            full.append(f + " (not placed: run everything)")
    if full:
        return "full", True, True, ["Everything runs, for:"] + ["  " + f for f in full]
    if not rust and not reads:
        return "docs", False, False, ["Nothing the Linux line tests changed:"] + ["  " + f for f in quiet]
    report = []
    if rust:
        report.append("Rust changed (%d files): its tests, the relay's image and the end-to-end suite run." % len(rust))
    if reads:
        report += ["The end-to-end suite runs, for the files it reads:"] + ["  " + f for f in reads]
    if quiet:
        report.append("Not read by this line: " + ", ".join(quiet))
    return "selective", True, bool(rust), report


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True, help="the ref the pull request merges into, e.g. origin/main")
    ap.add_argument("--event", default=os.environ.get("GITHUB_EVENT_NAME", "pull_request"))
    a = ap.parse_args()

    if a.event != "pull_request":
        mode, e2e, rust, report = "full", True, True, ["%s: everything runs." % a.event]
    else:
        diff = ["git", "diff", "--name-only", "--no-renames", "-z", a.base + "...HEAD"]
        files = subprocess.run(diff, check=True, capture_output=True, text=True).stdout.split("\0")[:-1]
        mode, e2e, rust, report = choose(files)
        report.insert(0, "Files changed against %s: %d" % (a.base, len(files)))

    report.insert(0, "Mode: " + mode)
    print("\n".join(report))
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as o:
            o.write("mode=%s\ne2e=%s\nrust=%s\n" % (mode, str(e2e).lower(), str(rust).lower()))
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as o:
            o.write("### What this run tests (scripts/ci_select.py)\n```\n" + "\n".join(report) + "\n```\n")


if __name__ == "__main__":
    main()
