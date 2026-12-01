import { expect, test } from "@playwright/test";
import { launch, snap } from "./app";

// 工单 #224: on a bot's page, what other agents handed it (here, the sessions the CLI started for Gemini CLI) is one
// line with its count, folded as the archived are — not a list that only grows; opened, it lists every one, as many as
// its count says, and folds again.
test("别的 Agent 派给它的: folded with its count, opened to every one, folded again", async () => {
  const { page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("button", { name: /^Gemini CLI/ }).first().click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Gemini CLI/ });
  await bot.locator(".conv-all-btn").click();
  const flyout = bot.locator(".conv-flyout");
  const group = flyout.getByRole("button", { name: /^别的 Agent 派给它的 · \d+/ });
  await expect(group).toBeVisible({ timeout: 30_000 });
  await expect(group).toHaveAttribute("aria-expanded", "false");
  const n = Number((await group.innerText()).match(/· (\d+)/)![1]);
  expect(n).toBeGreaterThan(0);
  const handed = flyout.locator(".bot-work");
  await expect(handed).toHaveCount(0);
  // Short once folded, the list still takes ↓ from its button: focus moves into it.
  await page.keyboard.press("ArrowDown");
  await expect.poll(() => flyout.evaluate((el) => el.contains(document.activeElement))).toBe(true);
  await snap(page, "othersfolded-folded");
  await group.click();
  await expect(group).toHaveAttribute("aria-expanded", "true");
  await expect(handed).toHaveCount(n);
  await snap(page, "othersfolded-open");
  await group.click();
  await expect(handed).toHaveCount(0);
});
