import { expect, test, type Page } from "@playwright/test";
import { launch, snap } from "./app";

// 工单 #199: an archived conversation is deleted from the archived group of "全部对话" — its own bin in the row, by
// the open and unarchive icons; asked first (it can't be undone), then gone for good: from the list at once, said so
// in the list, and not back when the app opens again. Only the archived have it: a conversation still open has no bin.
// The bot here is this computer's Gemini CLI, the scripted agent: "say X" answers X.

/** The words kept on this computer as drafts of conversations (session/drafts.ts). */
const drafts = (page: Page) =>
  page.evaluate(() => Object.keys(localStorage).filter((k) => k.startsWith("aide.composer.draft.v1:")).map((k) => localStorage.getItem(k)));

/** Gemini CLI's page, and what on it this spec uses. */
async function geminiPage(page: Page) {
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("group", { name: "owner-mac" }).getByRole("button", { name: /^Gemini CLI/ }).click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Gemini CLI/ });
  const composer = bot.locator("form.composer");
  return {
    bot,
    box: composer.getByRole("textbox", { name: "给 Gemini CLI 发消息" }),
    current: bot.locator(".bot-stream .conv-row.cur:not(.conv-next)"),
    allBtn: bot.locator(".conv-all-btn"),
    flyout: bot.locator(".conv-flyout"),
  };
}

test("an archived conversation is deleted from the archived list, once confirmed, for good; an open one has no delete (工单 #199)", async () => {
  const { app, page } = await launch();
  const { bot, box, current, allBtn, flyout } = await geminiPage(page);

  // A test conversation, archived.
  if (await bot.locator(".conv-new").isEnabled()) await bot.locator(".conv-new").click();
  await box.fill("say 要删的测试对话");
  await box.press("Enter");
  await expect(current).toHaveCount(1, { timeout: 30_000 });
  await expect(current.locator(".sdot.d")).toHaveCount(1, { timeout: 60_000 }); // idle: the turn done (queued or starting don't say 进行中 either)
  const goneTitle = (await current.locator(".conv-t b").textContent())!;
  await current.getByRole("button", { name: "更多" }).click();
  await page.getByRole("menu", { name: "更多" }).getByRole("menuitem", { name: "归档" }).click();
  await expect(bot.locator(".composer-state")).toContainText("已归档", { timeout: 30_000 });
  // Words written to it and never sent: kept on this computer as its draft (工单 #291 #7), until it is deleted.
  await box.fill("没发出去的半句话");
  // Another, left open.
  await bot.locator(".conv-new").click();
  await box.fill("say 留着的对话");
  await box.press("Enter");
  await expect(current).not.toContainText(goneTitle, { timeout: 30_000 });
  await expect(current.locator(".sdot.d")).toHaveCount(1, { timeout: 60_000 }); // idle: the turn done (queued or starting don't say 进行中 either)
  const keptTitle = (await current.locator(".conv-t b").textContent())!;

  await allBtn.click();
  await expect(flyout).toBeVisible();
  const kept = flyout.locator(".conv-row", { hasText: keptTitle });
  await kept.hover();
  await expect(kept.getByRole("button", { name: "归档", exact: true })).toBeVisible();
  await expect(kept.getByRole("button", { name: "删除", exact: true })).toHaveCount(0); // open: archive first, then delete
  await flyout.getByRole("button", { name: /^已归档 · \d+/ }).click();
  const gone = flyout.locator(".conv-row", { hasText: goneTitle });
  await gone.hover();
  // The conversation, open, unarchive and delete, in one row.
  await expect(gone.getByRole("button")).toHaveCount(4);
  await expect(gone.getByRole("button", { name: "打开完整对话", exact: true })).toBeVisible();
  await expect(gone.getByRole("button", { name: "取消归档", exact: true })).toBeVisible();
  const del = gone.getByRole("button", { name: "删除", exact: true });
  await expect(del).toBeVisible();

  // Asked first, saying it can't be undone; cancelled, nothing goes and the list stays open.
  await del.click();
  const sheet = page.getByRole("dialog", { name: `删除「${goneTitle}」？` });
  await expect(sheet).toBeVisible();
  await expect(sheet).toContainText("无法恢复");
  await snap(page, "archiveddelete-confirm");
  await sheet.getByRole("button", { name: "取消" }).click();
  await expect(sheet).toHaveCount(0);
  await expect(flyout).toBeVisible();
  await expect(gone).toBeVisible();

  // Confirmed: gone from the list at once, and said so there; the open one stays.
  expect(await drafts(page)).toContain("没发出去的半句话");
  await gone.hover();
  await del.click();
  await sheet.getByRole("button", { name: "删除任务", exact: true }).click();
  await expect(sheet).toHaveCount(0);
  await expect(flyout).toBeVisible();
  await expect(flyout.locator(".conv-note")).toHaveText(`已删除「${goneTitle}」`, { timeout: 30_000 });
  await expect(gone).toHaveCount(0, { timeout: 30_000 });
  await expect(kept).toBeVisible();
  // What was being written to it went with it (工单 #297 #35).
  await expect.poll(() => drafts(page)).not.toContain("没发出去的半句话");
  await snap(page, "archiveddelete-done");

  // The app opened again: still gone, the open one still there.
  await app.close();
  const again = await launch();
  const g = await geminiPage(again.page);
  await g.allBtn.click();
  await expect(g.flyout.locator(".conv-row", { hasText: keptTitle })).toBeVisible({ timeout: 30_000 });
  const archived = g.flyout.getByRole("button", { name: /^已归档 · \d+/ });
  if (await archived.count()) await archived.click();
  await expect(g.flyout.locator(".conv-row", { hasText: goneTitle })).toHaveCount(0);
  await expect(g.flyout.locator(".conv-note")).toHaveCount(0);
});
