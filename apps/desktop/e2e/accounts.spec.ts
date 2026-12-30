import { expect, test } from "@playwright/test";
import { launch, openWork, sessionList, snap, sys } from "./app";

// A coding agent's accounts (工单 #191, docs/agent-accounts.md), on Antigravity's settings page: the owner adds an
// account, which signs Antigravity in to it from Aide (its server writing its sign-in in the folder Aide made for it),
// selects it, and a session started then runs with that folder; removing it asks first and says it deletes that folder.

test("an account of Antigravity: added, signed in, selected, and a new session runs with its folder", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click({ timeout: 30_000 });
  await page.getByRole("region", { name: /^Antigravity/ }).getByRole("button", { name: "设置" }).click();
  const accounts = page.getByRole("region", { name: "账号", exact: true });
  await expect(accounts).toContainText(sys("Aide 从不读取、拷贝或改写任何登录凭据", "Aide 从不读取、复制或改写任何登录凭据"));
  const system = accounts.getByRole("group", { name: "账号「系统默认」" });
  await expect(system).toContainText("使用中 · 已登录", { timeout: 60_000 });

  await accounts.getByLabel("新账号的名字").fill("工作号");
  await accounts.getByRole("button", { name: "添加账号" }).click();
  const work = accounts.getByRole("group", { name: "账号「工作号」" });
  // Added, its sign-in started at once; the scripted server signs in without a browser.
  await expect(work).toContainText("已登录", { timeout: 60_000 });
  const dir = (await work.locator(".acct-dir").textContent()) ?? "";
  expect(dir).toMatch(/[\\/]accounts[\\/]antigravity[\\/][0-9a-f]{16}$/);
  await expect(system.getByRole("radio")).toBeChecked();
  await work.scrollIntoViewIfNeeded();
  await snap(page, "191-added");

  await work.getByRole("radio", { name: "使用「工作号」" }).click(); // checked once the machine says so
  await expect(work).toContainText("使用中 · 已登录", { timeout: 60_000 });
  await expect(system).not.toContainText("使用中");
  // Checked again at once, with the account's folder: a check like any other, not "never checked".
  const head = page.locator(".bot-head");
  await expect(head).not.toContainText("正在检测", { timeout: 60_000 });
  await expect(head).not.toContainText("状态未知");
  await work.scrollIntoViewIfNeeded();
  await snap(page, "191-selected");

  // A session started now runs with the account's folder (the scripted agent says its GEMINI_HOME).
  await (await sessionList(page)).waitFor();
  await page.locator(".side-h").getByRole("button", { name: "新建任务" }).click();
  const sheet = page.getByRole("dialog", { name: "新建任务" });
  await sheet.getByRole("radiogroup", { name: "Agent" }).getByRole("radio", { name: "Antigravity" }).click();
  await sheet.getByLabel("消息", { exact: true }).fill("env GEMINI_HOME");
  await sheet.getByRole("button", { name: "启动" }).click();
  await expect(sheet).toBeHidden();
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText(`env: GEMINI_HOME=${dir}`, { timeout: 60_000 });
  await snap(page, "191-session");

  // Back on the system default; removing the account asks first and names the folder it deletes.
  await openWork(app, page);
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click();
  await page.getByRole("region", { name: /^Antigravity/ }).getByRole("button", { name: "设置" }).click();
  await system.getByRole("radio").click();
  await expect(system).toContainText("使用中", { timeout: 60_000 });
  await work.getByRole("button", { name: "删除" }).click();
  const confirm = page.getByRole("dialog", { name: /删除账号「工作号」/ });
  await expect(confirm).toContainText(dir);
  await snap(page, "191-remove");
  await confirm.getByRole("button", { name: "删除账号和它的文件夹" }).click();
  await expect(work).toHaveCount(0, { timeout: 30_000 });
  await app.close();
});
