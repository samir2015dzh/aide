import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, pick, snap } from "./app";

// Automations (工单 #189, docs/automations.md), on their settings page: one is made turned off, saying so; Run Once
// starts its session, titled for it, which opens from the list; turned on it has its next run on its machine's clock,
// off it says so; changed, its schedule reads anew; deleted after asking.

async function openSettings(app: ElectronApplication, page: Page, tab?: string): Promise<Page> {
  const [win] = await Promise.all([app.waitForEvent("window"), page.evaluate((t) => window.aide?.openSettings(t), tab)]);
  await win.waitForLoadState();
  return win;
}

test("an automation: made off, run once into its session, turned on and off, changed, deleted", async () => {
  const { app, page } = await launch();
  const settings = await openSettings(app, page, "automations");
  await settings.setViewportSize({ width: 1000, height: 760 });
  const main = settings.getByRole("main", { name: "定时任务" });
  await expect(main).toContainText("还没有定时任务", { timeout: 30_000 });
  await expect(main).toContainText("按所在机器自己的本地时间运行");

  await main.getByRole("button", { name: "新建定时任务" }).click();
  const sheet = settings.getByRole("dialog", { name: "新建定时任务" });
  await sheet.getByLabel("名称").fill("早报");
  await sheet.getByRole("radiogroup", { name: "Agent" }).getByRole("radio", { name: /Gemini/ }).click();
  await expect(sheet.getByRole("radiogroup", { name: "重复" }).getByRole("radio", { name: "工作日" })).toHaveAttribute("aria-checked", "true");
  await sheet.getByLabel("时间").fill("09:00");
  await sheet.getByLabel("提示词").fill("say 早上好");
  await expect(sheet).toContainText("新建的定时任务是关着的");
  await expect(sheet).toContainText("按 owner-mac 自己的本地时间");
  await snap(settings, "189-new");
  await sheet.getByRole("button", { name: "新建" }).click();
  await expect(sheet).toBeHidden();

  const row = main.getByRole("listitem", { name: "早报" });
  await expect(row).toContainText(/owner-mac\/demo · Gemini[^·]* · 每个工作日 09:00 · \S+ \(UTC[+-]\d/); // on the machine's clock, its zone named
  await expect(row).toContainText("还没运行过");
  await expect(row).toContainText("已关闭");
  const sw = row.getByRole("switch", { name: "打开「早报」" });
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await snap(settings, "189-list-off");

  // Run Once, though it is off: its session starts, and opens from the list in the main window.
  await row.getByRole("button", { name: "试跑一次" }).click();
  await expect(row).toContainText("上次运行", { timeout: 30_000 });
  await expect(row).toContainText("（试跑）");
  await snap(settings, "189-ran");
  await row.getByRole("button", { name: "打开会话" }).click();
  await expect(page.getByRole("heading", { name: "定时：早报" }).first()).toBeVisible({ timeout: 30_000 });
  await snap(page, "189-session");

  // On: its next run; off again: says so.
  await sw.click();
  await expect(sw).toHaveAttribute("aria-checked", "true");
  await expect(row).toContainText("下次：");
  await snap(settings, "189-on");
  await sw.click();
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await expect(row).toContainText("已关闭");

  // Changed to once a week.
  await row.getByRole("button", { name: "编辑" }).click();
  const edit = settings.getByRole("dialog", { name: "编辑定时任务" });
  await edit.getByRole("radiogroup", { name: "重复" }).getByRole("radio", { name: "每周" }).click();
  await pick(edit.getByRole("button", { name: "星期" }), "周五");
  await edit.getByLabel("时间").fill("17:30");
  await snap(settings, "189-edit");
  await edit.getByRole("button", { name: "保存" }).click();
  await expect(edit).toBeHidden();
  await expect(row).toContainText("每周五 17:30");
  await expect(row).toContainText("上次运行"); // its runs stay

  // Deleted, after asking.
  await row.getByRole("button", { name: "删除" }).click();
  const ask = settings.getByRole("dialog", { name: "删除「早报」？" });
  await expect(ask).toContainText("它开过的会话保留");
  await ask.getByRole("button", { name: "删除" }).click();
  await expect(main).toContainText("还没有定时任务");
  await app.close();
});
