import { expect, test } from "@playwright/test";
import { launch, pick, snap } from "./app";

// A coding agent its machine found has a settings page like a connected agent's grant page (工单 #93): what it can use
// (its machine, its projects), its kind told from what it is until the owner files it otherwise (#52: the owner's say
// first, kept on its machine), its name and icon, its scope, stopping it. Filed personal, it is listed with the
// personal agents; named, it is called by the name everywhere. All on its settings page (工单 #97).

test("Claude Code's settings: what it can use, its kind changed and back, renamed, stopped and resumed", async () => {
  const { page } = await launch();
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("button", { name: /^Claude Code/ }).first().click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Claude Code/ });
  // Its settings are a page of their own, from the button in its head (工单 #97).
  await bot.getByRole("button", { name: "设置", exact: true }).click();
  const settings = page.getByRole("region", { name: /^Claude Code.* 的设置$/ });
  // The machine it runs on, which can't be changed, is in the page's head, no setting of its own.
  await expect(settings.locator(".bot-head")).toContainText("在 owner-mac 上运行");
  await expect(settings.getByRole("region", { name: "可以用什么" })).toHaveCount(0);
  await expect(settings.getByRole("button", { name: "修改可以用的范围" })).toBeVisible();
  // 工单 #193: its state once, in the head's pill — the 连接 section says only what it adds; its projects once, in one
  // block with what changes them, under one heading.
  const word = (await settings.locator(".bot-pill").innerText()).trim();
  await expect(settings.getByRole("region", { name: "连接" })).not.toContainText(word);
  await expect(settings.getByRole("region", { name: "项目", exact: true })).toHaveCount(1);
  await expect(settings.getByRole("region", { name: "项目", exact: true }).getByRole("button", { name: "修改可以用的范围" })).toBeVisible();
  // What a grant has and it hasn't is not there: no expiry, no exec switch. Its one switch is its own automatic quota
  // warm-up (工单 #222).
  await expect(settings.getByRole("switch")).toHaveCount(1);
  await expect(settings.getByRole("switch", { name: "自动预热" })).toBeVisible();
  // Who it is signed in as, and its accounts: one section (they were two of nearly one name).
  await expect(settings.getByRole("region", { name: "账号", exact: true })).toContainText("Claude Code");
  await expect(settings.getByRole("region", { name: "登录账号" })).toHaveCount(0);
  await snap(page, "agentsettings-claude");

  // Its kind: filed personal, it moves to the personal agents; back to told from what it is, it returns.
  const kind = settings.getByRole("button", { name: "类别" });
  await expect(kind).toHaveText(/自动判断 · 本机编码 Agent/);
  await pick(kind, "个人 Agent");
  const personal = roster.getByRole("group", { name: /^个人/ });
  await expect(personal.getByRole("button", { name: /^Claude Code/ })).toBeVisible({ timeout: 30_000 });
  await expect(kind).toHaveText("个人 Agent");
  await pick(kind, /^自动判断/);
  await expect(personal.getByRole("button", { name: /^Claude Code/ })).toHaveCount(0, { timeout: 30_000 });

  // Stopped, it takes no work; used again, it does.
  await settings.getByRole("button", { name: "暂停", exact: true }).click();
  await expect(settings.locator(".bot-pill")).toHaveText("已暂停", { timeout: 30_000 });
  await settings.getByRole("button", { name: "恢复", exact: true }).click();
  await expect(settings.locator(".bot-pill")).not.toHaveText("已暂停", { timeout: 30_000 });

  // Renamed from its settings: called by the name in the roster and on its page.
  await settings.getByRole("region", { name: "名字和头像" }).getByRole("button", { name: "给它起名字、换头像" }).click();
  const form = page.getByRole("dialog", { name: "添加联系人" });
  await form.getByLabel("名字", { exact: true }).fill("写代码的");
  await form.getByRole("button", { name: "保存" }).click();
  await expect(roster.getByRole("button", { name: /^写代码的/ })).toBeVisible({ timeout: 30_000 });
  await page.getByRole("button", { name: "返回 写代码的" }).click();
  await expect(page.getByRole("region", { name: "写代码的", exact: true }).getByRole("heading", { level: 1 })).toHaveText("写代码的");
});
