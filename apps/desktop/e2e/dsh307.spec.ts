import { expect, test, type Page } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { fixture, launch, snap } from "./app";
import { showSidebar } from "./sessions";

// 工单 #307: DSH Desktop is open (a stand-in process of its name) and its Aide plugin, 0.3.0 put in weeks ago, never
// answers. Every page that shows the plugin says it is not online and may be too old, never to restart, with 重新安装／
// 更新插件 right there; pressed, the install goes on in the same place, and once the new one is in, while DSH Desktop is
// still the one from before, a restart is what is asked for.

test.describe.configure({ timeout: 240_000 });

const why = "装的是 0.3.0，配套的是 0.10.0，可能太旧，在现在的 DSH 里跑不起来。重启解决不了，点「重新安装／更新插件」换上新版";
const reinstall = { name: "重新安装／更新插件" };

test("a plugin that never comes up: said so on every page, installed again from there, then a restart asked for", async () => {
  const { app, page } = await launch();
  const openSettings = async (tab: string): Promise<Page> => {
    const [win] = await Promise.all([app.waitForEvent("window"), page.evaluate((t) => window.aide?.openSettings(t), tab)]);
    await win.waitForLoadState();
    return win;
  };

  // 需要你处理 lists it, on the overview the app opens at, and leads to DSH's page.
  const row = page.getByRole("region", { name: "需要你处理" }).getByRole("listitem").filter({ hasText: /上 DSH 的 Aide 插件没上线/ });
  await expect(row).toHaveCount(1, { timeout: 60_000 });
  await expect(row).toContainText(why);
  await snap(page, "307-needs-you");
  await row.getByRole("button", { name: "去重新安装" }).click();
  await expect(page.getByRole("region", { name: /^DSH/ }).getByRole("region", { name: "插件没上线" })).toBeVisible();

  // The sidebar and DSH's page: its word, why, and the way out under it.
  await showSidebar(page);
  const sideBot = page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^DSH/ }).first();
  await expect(sideBot).toContainText("插件没上线", { timeout: 60_000 });
  await sideBot.click();
  const bot = page.getByRole("region", { name: /^DSH/ });
  await expect(bot.locator("header").first()).toContainText(why);
  const card = bot.getByRole("region", { name: "插件没上线" }).getByRole("region", { name: "安装 Aide 插件" });
  await expect(card.getByRole("button", reinstall)).toBeVisible();
  await expect(card).toContainText("插件包、配置备份都在那里");
  await snap(page, "307-bot-silent");

  // A taken-over session of DSH's own: why nothing goes, and the same way out.
  await bot.getByRole("button", { name: /全部对话/ }).click();
  await bot.getByRole("region", { name: "它自己的会话" }).getByRole("button", { name: /看一下 README/ }).click({ timeout: 30_000 });
  await page.getByRole("button", { name: "接管这个会话" }).click();
  await page.getByRole("dialog", { name: "开启接管？" }).getByRole("button", { name: "开启接管" }).click();
  const dock = page.locator(".dsh-dock");
  await expect(dock.getByRole("status").filter({ hasText: why })).toBeVisible({ timeout: 30_000 });
  await expect(dock.getByRole("button", reinstall)).toBeVisible();
  await expect(dock).not.toContainText("重启 DSH Desktop 后生效");
  await expect(page.getByRole("region", { name: "安装 Aide 插件" })).toHaveCount(1); // there, not at the page's head too
  await snap(page, "307-session-silent");

  // Settings › Connect and the machine's page.
  const settings = await openSettings("connect");
  const plugin = settings.getByRole("main", { name: "连接" }).getByRole("region", { name: "状态" }).getByRole("group", { name: "DSH 的 Aide 插件" });
  await expect(plugin).toContainText("已安装，但没上线", { timeout: 30_000 });
  // Its state and the button; why, behind 为什么….
  await expect(plugin.getByText(why)).toBeHidden();
  await plugin.getByText("为什么…").click();
  await expect(plugin.getByText(why)).toBeVisible();
  await expect(plugin.getByRole("button", reinstall)).toBeVisible();
  await plugin.scrollIntoViewIfNeeded();
  await snap(settings, "307-connect-silent");
  await settings.getByRole("navigation", { name: "设置" }).getByRole("button", { name: /^机器/ }).click();
  const machine = settings.getByRole("main", { name: "机器" });
  await machine.getByRole("list", { name: "机器" }).getByRole("button", { name: /^owner-mac/ }).click();
  const entry = machine.getByRole("list", { name: "编码 Agent" }).getByRole("listitem", { name: "DSH" });
  await expect(entry).toContainText("已安装，但没上线", { timeout: 30_000 });
  await expect(entry.getByRole("button", reinstall)).toBeVisible();
  await entry.scrollIntoViewIfNeeded();
  await snap(settings, "307-machine-silent");
  await settings.close();

  // Pressed where it is said: DSH's configuration is backed up, and how the install goes shows in the same place.
  await dock.getByRole("button", reinstall).click();
  await expect(dock.getByRole("button", { name: "看安装任务" })).toBeVisible({ timeout: 30_000 });
  expect(fs.readdirSync(path.join(fixture.dshHome!, "aide-bridge", "backups"))).toHaveLength(1);
  // Here DSH (a stand-in) ended without a report: said, and to be tried again.
  await expect(dock.getByRole("status").filter({ hasText: "DSH 没装成功：" })).toBeVisible({ timeout: 60_000 });
  await expect(dock.getByRole("button", { name: "再让 DSH 试一次" })).toBeVisible();
  await expect(sideBot).toContainText("插件没装成功", { timeout: 60_000 });

  // The new one in, DSH Desktop not restarted: now it is a restart, on every page.
  const dir = path.join(fixture.dshHome!, "profiles", "desktop", "node_modules", "@aide", "dsh-bridge");
  fs.writeFileSync(path.join(dir, "package.json"), JSON.stringify({ name: "@aide/dsh-bridge", version: "0.9.0" }));
  fs.utimesSync(dir, new Date(), new Date());
  fs.writeFileSync(path.join(fixture.dshHome!, "aide-bridge", "install-report.json"), JSON.stringify({ ok: true, reason: "没能重启 DSH Desktop", at: new Date().toISOString() }));
  await expect(dock.getByRole("status").filter({ hasText: "重启 DSH Desktop 后生效" })).toBeVisible({ timeout: 30_000 });
  await expect(dock.getByRole("button", reinstall)).toHaveCount(0);
  await expect(sideBot).toContainText("插件待重启", { timeout: 60_000 });
  await snap(page, "307-session-restart");
  await app.close();
});
