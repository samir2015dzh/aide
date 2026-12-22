import { expect, test } from "@playwright/test";
import { cli, fixture, launch, snap } from "./app";

// 工单 #312: the owner archives and deletes what other agents handed a bot (here, the sessions the CLI's agent started
// for Gemini CLI) from its group in "全部对话", as they do their own: archived it stays in the group, apart, and can be
// brought back or, once confirmed, deleted for good. One the agent interrupted, one that finished and one the agent
// archived itself all go. The agent then finds what is left as the machine has it.
test("the owner archives, brings back and deletes what other agents handed a bot (工单 #312)", async () => {
  await cli("session", "interrupt", fixture.sessions["跑很久"]);
  const { page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("group", { name: "owner-mac" }).getByRole("button", { name: /^Gemini CLI/ }).click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Gemini CLI/ });
  await bot.locator(".conv-all-btn").click();
  const flyout = bot.locator(".conv-flyout");
  const group = flyout.getByRole("button", { name: /^别的 Agent 派给它的 · \d+/ });
  const archivedGroup = flyout.getByRole("button", { name: /^其中已归档 · \d+/ });
  const count = async (g: typeof group) => Number((await g.innerText()).match(/· (\d+)/)![1]);
  const row = (title: string) => flyout.locator(".conv-row", { has: page.getByText(title, { exact: true }) });
  const act = async (title: string, name: string) => {
    await row(title).hover();
    await row(title).getByRole("button", { name, exact: true }).click();
  };
  await group.click({ timeout: 30_000 });
  await expect(archivedGroup).toHaveText("其中已归档 · 1"); // the one the agent archived itself
  const n = await count(group);

  // A finished one and an interrupted one: archived by the owner, though an agent started them. Open, no delete.
  await row("写 hello").hover();
  await expect(row("写 hello").getByRole("button", { name: "归档", exact: true })).toBeVisible();
  await expect(row("写 hello").getByRole("button", { name: "删除", exact: true })).toHaveCount(0);
  await snap(page, "othersmanage312-open");
  await act("写 hello", "归档");
  await expect(archivedGroup).toHaveText("其中已归档 · 2", { timeout: 30_000 });
  await expect(row("写 hello")).toHaveCount(0); // folded with the archived of them
  await act("跑很久", "归档");
  await expect(archivedGroup).toHaveText("其中已归档 · 3", { timeout: 30_000 });
  await expect.poll(() => count(group)).toBe(n - 2);

  // Brought back, it is among the open ones again; archived once more.
  await archivedGroup.click();
  await act("写 hello", "取消归档");
  await expect(archivedGroup).toHaveText("其中已归档 · 2", { timeout: 30_000 });
  await expect(row("写 hello").getByRole("button", { name: "归档", exact: true })).toHaveCount(1);
  await act("写 hello", "归档");
  await expect(archivedGroup).toHaveText("其中已归档 · 3", { timeout: 30_000 });
  await snap(page, "othersmanage312-archived");

  // Deleted, each asked first and said in the list: the owner's own archiving, and the agent's.
  for (const [i, title] of ["写 hello", "跑很久", "归档的"].entries()) {
    await act(title, "删除");
    const sheet = page.getByRole("dialog", { name: `删除「${title}」？` });
    await expect(sheet).toContainText("无法恢复");
    await sheet.getByRole("button", { name: "删除任务", exact: true }).click();
    await expect(flyout.locator(".conv-note")).toHaveText(`已删除「${title}」`, { timeout: 30_000 });
    await expect(flyout.locator(".conv-note")).toBeInViewport({ ratio: 1 }); // in sight, however long the list
    await expect(row(title)).toHaveCount(0);
    if (i === 0) await snap(page, "othersmanage312-deleted");
  }
  await expect(archivedGroup).toHaveCount(0);
  await expect(group).toHaveText(`别的 Agent 派给它的 · ${n - 2}`);

  // Gone on the machine too: the agent that started them finds them no more, the others it still has.
  for (const title of ["写 hello", "跑很久", "归档的"]) await expect(cli("session", "get", fixture.sessions[title])).rejects.toThrow(/not found/);
  expect(await cli("session", "get", fixture.sessions["限流"])).toContain(fixture.sessions["限流"]);
});
