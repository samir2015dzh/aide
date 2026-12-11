import { expect, test } from "@playwright/test";
import { launch, snap } from "./app";

// 工单 #202: a personal agent's conversations on its page. Which one is shown is said by its own title and when it last
// had news, not by the agent's name they all share; the others are in 全部对话, not a list that grows over the page.
// One archived leaves the list at once, said with an undo, into the archived group, where it is deleted for good once
// confirmed (工单 #199). Muse here is a personal agent that logged in once (its grant is on this computer's machine).

test("a personal agent's conversations: told apart, archived with an undo, deleted from the archived (工单 #202)", async () => {
  const { page } = await launch();
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("button", { name: /^Muse/ }).click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: "Muse" });
  const bar = bot.locator(".bot-chat-bar");
  const title = bar.locator(".bot-chat-title");
  const allBtn = bar.locator(".conv-all-btn");
  const flyout = bot.locator(".conv-flyout");
  // Before the owner writes, it is a new conversation, by when: not "Muse".
  await expect(title).toContainText("正在聊：新对话", { timeout: 30_000 });
  await expect(title).not.toContainText("Muse");

  // A second one: two in 全部对话, the one shown marked.
  await bar.getByRole("button", { name: "新对话", exact: true }).click();
  await expect(allBtn).toHaveText("全部对话 · 2", { timeout: 30_000 });
  await allBtn.click();
  const rows = flyout.locator(".conv-row");
  await expect(rows).toHaveCount(2);
  await expect(flyout.locator(".conv-row.cur")).toHaveCount(1);
  await expect(rows.first().getByRole("button", { name: "删除", exact: true })).toHaveCount(0); // open: archive first
  await snap(page, "personalconvs-list");

  // The one shown archived: off the list at once, with an undo; the page goes on in the other.
  await flyout.locator(".conv-row.cur").getByRole("button", { name: "归档", exact: true }).click();
  await expect(page.locator(".toast")).toContainText("已归档「新对话」");
  await expect(page.locator(".toast").getByRole("button", { name: "撤销" })).toBeVisible();
  await expect(flyout.locator(".conv-row")).toHaveCount(1);
  await expect(title).toContainText("正在聊：");
  const group = flyout.getByRole("button", { name: /^已归档 · 1/ });
  await expect(group).toBeVisible();
  // Counted as the list shows them (工单 #221): 全部对话 the open one alone; the archived one says itself under 已归档 · 1.
  await expect(allBtn).toHaveText("全部对话 · 1");
  await expect(flyout.locator(".conv-flyout-h")).toContainText("全部对话 · 1");

  // Deleted from the archived group, once confirmed: gone, said so in the list.
  await group.click();
  const archived = flyout.locator(".conv-row").nth(1);
  await archived.hover();
  await archived.getByRole("button", { name: "删除", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "删除对话「新对话」？" });
  await expect(sheet).toContainText("无法恢复");
  await sheet.getByRole("button", { name: "删除对话", exact: true }).click();
  await expect(sheet).toHaveCount(0);
  await expect(flyout.locator(".conv-note")).toHaveText("已删除「新对话」", { timeout: 30_000 });
  await expect(flyout.locator(".conv-row")).toHaveCount(1);
  await expect(group).toHaveCount(0, { timeout: 30_000 });
  await expect(allBtn).toHaveText("全部对话 · 1", { timeout: 30_000 });
  await snap(page, "personalconvs-deleted");
});
