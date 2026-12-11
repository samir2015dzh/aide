import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 工单 #274 and #275 on the desktop: a session started expecting files shows, in its settings, which of them its last
// turn left (only whether each exists); an automation's run history lists its runs, the session of each one click away.

async function call(page: Page, method: string, body: object): Promise<any> {
  return page.evaluate(
    async ([m, b]) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${m}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(b) })).json(),
    [method, body] as const,
  );
}

async function openSettings(app: ElectronApplication, page: Page, tab?: string): Promise<Page> {
  const [win] = await Promise.all([app.waitForEvent("window"), page.evaluate((t) => window.aide?.openSettings(t), tab)]);
  await win.waitForLoadState();
  return win;
}

test("expected outputs: the session's settings say which its turn left (工单 #274)", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const title = `outputs-${process.pid}`;
  const st = await call(page, "GetStatus", {});
  await call(page, "StartSession", {
    machineId: st.localMachineId,
    session: { idempotencyKey: title, agent: "gemini", projectId: "demo", title, prompt: "write out/report.md hello", expectedOutputs: ["out/report.md", "out/summary.json"] },
  });
  await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
  await expect(page.getByRole("heading", { name: title }).first()).toBeVisible({ timeout: 30_000 });
  await page.getByRole("button", { name: "会话设置" }).click();
  const card = page.getByRole("complementary", { name: "产出核对" });
  await expect(card).toContainText("缺 1 / 2", { timeout: 30_000 });
  await expect(card.getByLabel("out/summary.json：缺失")).toBeVisible();
  await expect(card.getByLabel("out/report.md：在")).toBeVisible();
  await expect(card).toContainText("第 1 轮结束时核对");
  await snap(page, "274-outputs");
  await app.close();
});

test("an automation's run history: each run, its session one click away (工单 #275)", async () => {
  const { app, page } = await launch();
  await (await sessionList(page)).waitFor();
  const st = await call(page, "GetStatus", {});
  const saved = await call(page, "SaveAutomation", {
    machineId: st.localMachineId,
    automation: { name: "周报", projectId: "demo", agent: "gemini", prompt: "say 本周完成", schedule: { kind: "KIND_WEEKLY", hour: 9, minute: 0, weekday: 1 } },
  });
  expect(saved.automation?.automationId, JSON.stringify(saved)).toBeTruthy();
  await call(page, "RunAutomation", { machineId: st.localMachineId, automationId: saved.automation.automationId });
  const settings = await openSettings(app, page, "automations");
  await settings.setViewportSize({ width: 1100, height: 760 });
  const main = settings.getByRole("main", { name: "定时任务" });
  const row = main.getByRole("listitem", { name: "周报" });
  await expect(row).toContainText("上次运行", { timeout: 30_000 });
  await row.getByRole("button", { name: "运行记录" }).click();
  const runs = settings.getByRole("dialog", { name: "「周报」运行记录" });
  await expect(runs).toContainText("最近 90 天，最多 200 条");
  const first = runs.getByRole("row").nth(1);
  await expect(first).toContainText("试跑");
  await expect(first).toContainText(/成功|运行中/, { timeout: 30_000 });
  await snap(settings, "275-runs");
  await first.getByRole("button", { name: "打开 ›" }).click();
  await expect(runs).toBeHidden();
  await expect(page.getByRole("heading", { name: "定时：周报" }).first()).toBeVisible({ timeout: 30_000 });
  await app.close();
});
