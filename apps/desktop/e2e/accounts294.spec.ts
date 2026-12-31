import fs from "node:fs";
import path from "node:path";
import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, onWindows, snap } from "./app";

// Every account of a coding agent with its own name and usage, read only (工单 #294), on this Mac's page: Claude Code's
// system default and the two accounts the owner added each say the address Claude Code names in its folder and the
// usage it read there, none of them another's; Codex's account signed in with an API key says the agent gives no usage.

test.skip(onWindows, "its stand-in Claude Code and Codex are shell scripts");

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

/** Claude Code's .claude.json signed in to uuid, its plan usage read a minute ago (工单 #104). */
function claudeConfig(uuid: string, fiveHour: number, week: number): string {
  const at = (h: number) => new Date(Date.now() + h * 3600_000).toISOString();
  return JSON.stringify({
    oauthAccount: { accountUuid: uuid },
    cachedUsageUtilization: {
      fetchedAtMs: Date.now() - 60_000,
      accountUuid: uuid,
      utilization: { five_hour: { utilization: fiveHour, resets_at: at(2) }, seven_day: { utilization: week, resets_at: at(72) } },
    },
  });
}

test("each account of an agent with its own name and usage, on its machine's page", async () => {
  test.setTimeout(300_000); // the accounts are read one after another, 10 seconds apart; one read before it is signed in, a minute later
  const { app, page } = await launch();
  const { machines } = await api<{ machines: { machineId: string; local?: boolean }[] }>(page, "ListMachines");
  const machineId = machines.find((m) => m.local)!.machineId;
  const add = async (agent: string, label: string, files: Record<string, string>) => {
    const { account } = await api<{ account: { id: string; dir: string } }>(page, "ChangeMachineAgentAccount", { machineId, change: { agent, add: label } });
    // Signed in as the agent would be: what it keeps in the account's folder.
    for (const [name, text] of Object.entries(files)) fs.writeFileSync(path.join(account.dir, name), text);
    return account;
  };
  await add("claude", "工作号", { email: "work@example.com", ".claude.json": claudeConfig("00000000-0000-4000-8000-0000000000a1", 31, 64) });
  await add("claude", "副号", { email: "side@example.com", ".claude.json": claudeConfig("00000000-0000-4000-8000-0000000000a2", 77, 12) });
  await add("codex", "密钥", { apikey: "" });

  const settings = await openSettings(app, page, `machines/${machineId}`);
  const list = settings.getByRole("list", { name: "编码 Agent" });
  const claude = list.getByRole("listitem", { name: "Claude Code" }).getByRole("list", { name: "各账号用量" });
  // The one in use is said there, with its usage, and not in the agent's own lines too.
  const lines = list.getByRole("listitem", { name: "Claude Code" }).locator(".ag-sub");
  await expect(lines).toBeVisible({ timeout: 30_000 });
  const row = (l: typeof claude, label: string) => l.getByRole("listitem", { name: `账号「${label}」` });
  await expect(row(claude, "系统默认")).toContainText("使用中", { timeout: 60_000 });
  await expect(row(claude, "系统默认")).toContainText("home@example.com");
  await expect(row(claude, "系统默认")).toContainText(/5h 20% · 周 40%/);
  await expect(lines).not.toContainText("home@example.com");
  await expect(lines).not.toContainText("5h 20%");
  // Read one after another, each with its own folder.
  await expect(row(claude, "工作号")).toContainText("work@example.com", { timeout: 120_000 });
  await expect(row(claude, "工作号")).toContainText(/5h 31% · 周 64%/, { timeout: 120_000 });
  await expect(row(claude, "副号")).toContainText("side@example.com", { timeout: 120_000 });
  await expect(row(claude, "副号")).toContainText(/5h 77% · 周 12%/, { timeout: 120_000 });
  await expect(row(claude, "工作号")).not.toContainText("使用中");

  const codex = list.getByRole("listitem", { name: "Codex" }).getByRole("list", { name: "各账号用量" });
  await expect(row(codex, "密钥")).toContainText("该 Agent 不提供用量", { timeout: 120_000 });
  await expect(row(codex, "密钥")).toContainText("未报出账号");
  await expect(row(codex, "系统默认")).toContainText("home@example.com");
  await list.getByRole("listitem", { name: "Claude Code" }).scrollIntoViewIfNeeded();
  await snap(settings, "294-accounts");
  await app.close();
});
