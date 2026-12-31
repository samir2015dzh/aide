import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, openParams, paramPill, pickParam, snap } from "./app";

// 工单 #180, as the owner met it on a real machine: no row or chip that does nothing when clicked.
// A: every agent the "not installed" list shows opens something: its Connect guide, or in place what it is, which
// command the machine looks for, its official page and its official ACP registry entry.
// C: on a Claude Code bot's page, with the model left at its default, reasoning effort and mode both open, and a new
// conversation runs with what was chosen (read back from the session).

async function openSettings(app: ElectronApplication, page: Page, tab?: string): Promise<Page> {
  const [win] = await Promise.all([app.waitForEvent("window"), page.evaluate((t) => window.aide?.openSettings(t), tab)]);
  await win.waitForLoadState();
  return win;
}

test("A: each not-installed agent opens something: its guide, or in place what it is and where to install it", async () => {
  const { app, page } = await launch();
  const settings = await openSettings(app, page, "machines");
  await settings.setViewportSize({ width: 1280, height: 900 });
  const panel = settings.getByRole("main", { name: "机器" });
  await panel.getByRole("list", { name: "机器" }).getByRole("button", { name: /^owner-mac/ }).click();
  const missing = panel.getByRole("list", { name: "没有安装的 Agent" });
  await expect(missing.getByRole("listitem").first()).toBeVisible({ timeout: 30_000 });
  // Every row is a button.
  const rows = missing.getByRole("listitem");
  const n = await rows.count();
  expect(n).toBeGreaterThan(3);
  for (let i = 0; i < n; i++) await expect(rows.nth(i).getByRole("button")).toHaveCount(1);
  // One with no guide opens in place: what it is, the command, its registry entry (the embedded snapshot here), its site.
  const cursor = missing.getByRole("listitem", { name: "Cursor" }).getByRole("button");
  await cursor.click();
  await expect(cursor).toHaveAttribute("aria-expanded", "true");
  const info = panel.getByRole("region", { name: "Cursor" });
  await expect(info).toContainText("Cursor 的编码 Agent 命令行");
  await expect(info).toContainText("cursor-agent");
  await expect(info).toContainText("只装 Cursor 桌面应用不够");
  await expect(info.getByRole("button", { name: /^官网/ })).toBeVisible();
  await expect(info.getByRole("button", { name: "重新检查" })).toBeVisible();
  await expect(info.getByText(/ACP 注册表/)).toBeVisible({ timeout: 30_000 });
  await expect(info.getByText("正在查官方 ACP 注册表…")).toHaveCount(0, { timeout: 30_000 });
  await info.scrollIntoViewIfNeeded();
  await snap(settings, "180-a-missing-open");
  // Clicked again, it closes; another opens in its place.
  await cursor.click();
  await expect(info).toHaveCount(0);
  await missing.getByRole("listitem", { name: "Goose" }).getByRole("button").click();
  await expect(panel.getByRole("region", { name: "Goose" })).toContainText("goose");
  await app.close();
});

test("C: Claude Code with the default model: effort and mode open, and a new conversation runs with them", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("group", { name: "owner-mac", exact: true }).getByRole("button", { name: /^Claude/ }).click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Claude/ });
  const pill = paramPill(bot);
  await expect(pill).toHaveAttribute("title", /^模型：默认 · Sonnet 5\.5$/m, { timeout: 30_000 });
  await expect(pill.locator(".ppill-w")).toHaveText("Sonnet"); // the default effort: not said
  // The default model's efforts, not a dead choice.
  const panel = await openParams(bot);
  await expect(panel.getByRole("radiogroup", { name: "推理强度" }).getByRole("radio")).toHaveText(["默认强度", "低", "中", "高", "超高", "最高"]);
  // Its modes (工单 #200): its own, auto among them, then the three presets, and in place how its own run here.
  const modes = panel.getByRole("radiogroup", { name: "模式" }).getByRole("radio");
  await expect(modes).toHaveText(["默认 · 完全权限", "手动（逐项询问）", "自动接受编辑", "计划模式", "自动模式", "不询问（要问的一律拒绝）", "跳过权限检查", "仅可查看", "工作区内修改", "完全权限", /自动模式要你的 Claude 账号和模型支持/]);
  await expect(modes.last()).toBeDisabled();
  await snap(page, "180-c-modes");
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await pickParam(bot, ["推理强度", "高"], ["模式", "自动模式"]);
  // As on the phone (工单 #203 B): the maker's logo, "Sonnet · 高" and the shield; each in full in the tooltip.
  await expect(pill.locator(".ppill-w")).toHaveText("Sonnet · 高");
  await expect(pill).toHaveAttribute("title", "模型：默认 · Sonnet 5.5\n推理强度：高\n模式：自动模式");
  await snap(page, "180-c-chosen");
  const box = bot.getByRole("textbox", { name: /^给 Claude/ });
  await box.fill("hello");
  await box.press("Enter");
  await expect(bot.locator(".composer-state")).toContainText("已开新对话", { timeout: 30_000 });
  // The session runs with them: read back from the machine.
  const s = await page.evaluate(async () => {
    const r = await fetch("app://aide/api/aide.local.v1.LocalService/ListSessions", { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
    const all = ((await r.json()).sessions ?? []) as { agent: string; mode?: string; effort?: string; createdAt?: string }[];
    return all.filter((x) => x.agent === "claude").sort((a, b) => (a.createdAt ?? "").localeCompare(b.createdAt ?? "")).pop();
  });
  expect(s?.mode).toBe("auto");
  expect(s?.effort).toBe("high");
  await app.close();
});
