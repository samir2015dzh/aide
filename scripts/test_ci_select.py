#!/usr/bin/env python3
"""Unit tests for scripts/ci_select.py."""

import unittest

from ci_select import choose


class ChooseTest(unittest.TestCase):
    def test_choose(self):
        for files, want in [
            (["docs/cli.md", "README.md", "rust/README.md"], ("docs", False, False)),
            (["apps/android/app/build.gradle.kts", "packages/owner-ts/src/h2.ts"], ("docs", False, False)),
            (["rust/crates/aide-relay/src/main.rs", "docs/cli.md"], ("selective", True, True)),
            (["apps/desktop/src/main/index.ts"], ("selective", True, False)),
            (["pnpm-lock.yaml"], ("selective", True, False)),
            (["proto/aide/relay/v1/relay.proto"], ("full", True, True)),
            (["docs/cli.md", ".github/workflows/ci.yml"], ("full", True, True)),
            (["something.new"], ("full", True, True)),
        ]:
            self.assertEqual(choose(files)[:3], want, files)


if __name__ == "__main__":
    unittest.main()
