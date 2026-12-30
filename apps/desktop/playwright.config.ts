import { defineConfig } from "@playwright/test";
import path from "node:path";

// Run through `make e2e RUN=TestDesktop` (rust/crates/aide-e2e), which sets up the world and
// passes it in AIDE_E2E_FIXTURE.
export default defineConfig({
  testDir: "e2e",
  workers: 1,
  timeout: 60_000,
  // CI runners are slow when several apps start at once.
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  outputDir: process.env.AIDE_PW_OUT ?? (process.env.AIDE_DESKTOP_OUT ? path.join(process.env.AIDE_DESKTOP_OUT, "test-results") : "test-results"),
});
