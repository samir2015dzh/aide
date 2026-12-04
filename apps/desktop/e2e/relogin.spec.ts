import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, onWindows, snap } from "./app";

// Switching the account a coding agent runs with (工单 #238), as the owner does it on this Mac's page: each entry says
// the account its agent is signed in to (Claude Code's email; Antigravity names none, which is said); "Switch account…"
// says first what it does, then signs the agent out and in afresh, its progress and outcome shown where it was asked;
// the default model the new account no longer offers is said at once, and set aside there with one button.

test.skip(onWindows, "its stand-in Claude Code and Antigravity are shell scripts");

async function openSettings(app: ElectronApplication, page: Page, tab: string): Promise<Page> {
  const [win] = await Promise.all([app.waitForEvent("window"), page.evaluate((t) => window.aide?.openSettings(t), tab)]);
  await win.waitForLoadState();
  return win;
}

async function api<T>(page: Page, method: string, body: object = {}): Promise<T> {
  return page.evaluate(
    async ([m, b]) => (await fetch(`app://aide/api/aide.local.v1.LocalService/${m}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(b) })).json(),
    [method, body] as const,
  );
}

test("the account an agent runs with: seen on its entry, switched from its page, its default model said gone", async () => {
  const { app, page } = await launch();
  const { machines } = await api<{ machines: { machineId: string; local?: boolean }[] }>(page, "ListMachines");
  const machineId = machines.find((m) => m.local)!.machineId;
  // The new account (the stand-in's) offers gemini-hydrogen alone: the default set before is gone after the switch.
  await api(page, "SetAgentDefaults", { machineId, defaults: { agent: "antigravity", model: "gemini-neon" } });
  const settings = await openSettings(app, page, `machines/${machineId}`);
  const list = settings.getByRole("list", { name: "编码 Agent" });
  await expect(list.getByRole("listitem", { name: "Claude Code" }).locator(".ag-sub")).toContainText("first@example.com", { timeout: 30_000 });
  await expect(list.getByRole("listitem", { name: "Antigravity" }).locator(".ag-sub")).toContainText("未报出账号", { timeout: 30_000 });
  await snap(settings, "238-roster");

  // Antigravity: no account named, said so; switched in place.
  await list.getByRole("listitem", { name: "Antigravity" }).locator(".ag-head").click();
  const agy = settings.getByRole("region", { name: "登录账号" });
  await expect(agy).toContainText("Antigravity 不报出登录的是哪个 Google 账号");
  await agy.getByRole("button", { name: "切换账号 / 重新登录…" }).click();
  await expect(agy).toContainText("会先在这台电脑上退出 Antigravity 现在的账号");
  await snap(settings, "238-antigravity-confirm");
  await agy.getByRole("button", { name: "退出并重新登录" }).click();
  await expect(agy).toContainText("换号完成", { timeout: 60_000 });
  await expect(agy).toContainText("之前设的默认模型 gemini-neon 新账号不提供了");
  await snap(settings, "238-antigravity-done");
  await agy.getByRole("button", { name: "改用新账号自己的默认模型" }).click();
  await expect(agy).not.toContainText("gemini-neon", { timeout: 30_000 });
  await settings.close();

  // Claude Code: its account named; switched, the new one named.
  const settings2 = await openSettings(app, page, `machines/${machineId}`);
  await settings2.getByRole("list", { name: "编码 Agent" }).getByRole("listitem", { name: "Claude Code" }).locator(".ag-head").click();
  const claude = settings2.getByRole("region", { name: "登录账号" });
  await expect(claude).toContainText("Claude Code 现在登录的是 first@example.com", { timeout: 30_000 });
  await claude.getByRole("button", { name: "切换账号 / 重新登录…" }).click();
  await claude.getByRole("button", { name: "退出并重新登录" }).click();
  await expect(claude).toContainText("换号完成", { timeout: 60_000 });
  await expect(claude).toContainText("Claude Code 现在登录的是 second@example.com", { timeout: 30_000 });
  await snap(settings2, "238-claude-done");
  await app.close();
});
