import { expect, test } from "@playwright/test";
import { launch, snap } from "./app";

// The update reminder (所有者 2026-12-16, 样式 A): Codex 0.170.0 on this Mac, 0.171.0 out. Without opening anything the
// overview says so in a blue banner, the sidebar's overview item counts it in blue, and one press updates it on the
// machine; once the machine reads the new version back, nothing is left to update.

test.describe.configure({ timeout: 180_000 });

test("a newer Codex out: a blue banner on the overview, its count on the sidebar, one press updating it", async () => {
  const { page, app } = await launch();
  try {
    const banner = page.getByRole("region", { name: "有 1 项可以更新" });
    await expect(banner).toBeVisible({ timeout: 60_000 });
    await expect(banner).toContainText("Codex · owner-mac");
    // Blue, apart from what waits on the owner.
    await expect(page.getByRole("navigation").getByRole("img", { name: "1 项可以更新" })).toHaveText("1");
    await snap(page, "updates-banner");

    await banner.getByRole("button", { name: "更新" }).click();
    // Updated on the machine and read back: the banner and the count go.
    await expect(banner).toHaveCount(0, { timeout: 90_000 });
    await expect(page.getByRole("navigation").getByRole("img", { name: /项可以更新/ })).toHaveCount(0);
  } finally {
    await app.close();
  }
});
