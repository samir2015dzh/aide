import { expect, test, type ElectronApplication } from "@playwright/test";
import { launch, snap } from "./app";
import { showSidebar } from "./sessions";

// 工单 #283: the Aide plugin in DSH Desktop older than the one Aide ships (here the real plugin at 0.3.0, in a stand-in
// DSH Host). The owner is told without opening the Connect page: DSH's bot reads 插件过旧, 需要你处理 has one row for
// it, and one notification is posted, once. The row leads to the bot's page, where the install is, which says it works
// in Aide's own project aide-dsh-bridge; that project is in none of the owner's lists, during the install or after.

test.describe.configure({ timeout: 180_000 });

type Hook = { notifications(): { id: string; title: string; body: string; click(): void }[] };
const bridgeNotices = (app: ElectronApplication) =>
  app.evaluate(() =>
    (globalThis as unknown as { aideTest: Hook }).aideTest
      .notifications()
      .filter((n) => n.id.startsWith("bridge-"))
      .map((n) => ({ id: n.id, title: n.title, body: n.body, first: (n as unknown as { first?: boolean }).first ?? false })),
  );

test("DSH's plugin out of date: 插件过旧 on its bot, one reminder, the install from it in Aide's own project, not in the list", async () => {
  const { app, page } = await launch();
  type Api = (method: string, body: object) => Promise<{ projects?: { projectId: string }[]; sessionId?: string }>;
  const api: Api = (method, body) =>
    page.evaluate(
      async ([m, b]) => (await fetch(`app://aide/api/aide.local.v1.LocalService/${m}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(b) })).json(),
      [method, body] as const,
    );
  const projects = async () => ((await api("ListProjects", {})).projects ?? []).map((p) => p.projectId);

  // The reminder, without opening anything: a row under 需要你处理, saying which machine, the versions and what to do.
  const needs = page.getByRole("region", { name: "需要你处理" });
  const row = needs.getByRole("listitem").filter({ hasText: /上 DSH 的 Aide 插件过旧/ });
  await expect(row).toHaveCount(1, { timeout: 60_000 });
  await expect(row).toContainText("0.3.0");
  await expect(row.getByTestId("bridge-outdated-install")).toHaveText("去安装新版");
  await snap(page, "283-overview-needs-you");

  // One notification, posted once: the same one a while later (a repeat would replace it with a new one).
  await expect.poll(async () => (await bridgeNotices(app)).length, { timeout: 30_000 }).toBe(1);
  const [n] = await bridgeNotices(app);
  expect(n.title).toMatch(/上 DSH 的 Aide 插件过旧$/);
  expect(n.body).toContain("0.3.0");
  await app.evaluate(() => {
    const hook = (globalThis as unknown as { aideTest: Hook }).aideTest;
    for (const x of hook.notifications()) if (x.id.startsWith("bridge-")) (x as unknown as { first: boolean }).first = true;
  });
  await page.waitForTimeout(12_000); // more than two of aided's looks at its agents
  expect(await bridgeNotices(app)).toEqual([{ ...n, first: true }]);
  await expect(row).toHaveCount(1);

  // The sidebar's DSH bot says it.
  await showSidebar(page);
  const sideBot = page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^DSH/ }).first();
  await expect(sideBot).toContainText("插件过旧");
  await snap(page, "283-sidebar-bot");

  // The row leads straight to the install, on DSH's bot page, which says where it works.
  await needs.getByTestId("bridge-outdated-install").click();
  const bot = page.getByRole("region", { name: /^DSH/ });
  const alert = bot.getByRole("region", { name: "插件过旧" });
  await expect(alert).toBeVisible();
  await expect(bot.locator("header").first()).toContainText("DSH 的 Aide 插件过旧（0.3.0，最新 0.10.1）");
  const card = alert.getByRole("region", { name: "安装 Aide 插件" });
  // One line and its button; where it works, behind 说明….
  await expect(card.getByText("这一单落在 Aide 专用的项目 aide-dsh-bridge")).toBeHidden();
  await card.getByText("说明…").click();
  await expect(card.getByText("这一单落在 Aide 专用的项目 aide-dsh-bridge")).toBeVisible();
  await expect(card).toContainText("不进你的项目列表，装完自动注销");
  await snap(page, "283-bot-install-card");

  // Handed to DSH: in aide-dsh-bridge, which none of the owner's lists has, then or after it ended.
  expect(await projects()).not.toContain("aide-dsh-bridge");
  await card.getByRole("button", { name: "让 DSH 装好它" }).click();
  await expect(card.getByRole("button", { name: "看安装任务" })).toBeVisible({ timeout: 30_000 });
  expect(await projects()).not.toContain("aide-dsh-bridge");
  expect(await projects()).toContain("demo");
  // The install's conversation is not read only for its project being in no list.
  await expect(page.getByText("这条对话的项目已经不在了")).toHaveCount(0);
  await snap(page, "283-bot-install-handed");
  type S = { sessionId: string; projectId: string; status: string; result?: string };
  const installs = async () => ((await api("ListSessions", {})) as { sessions?: S[] }).sessions?.filter((s) => s.projectId === "aide-dsh-bridge") ?? [];
  await expect.poll(async () => (await installs()).map((s) => s.status), { timeout: 60_000 }).toEqual(["SESSION_STATUS_IDLE"]);
  await page.waitForTimeout(25_000); // aided lets the project go within its next look
  expect(await projects()).not.toContain("aide-dsh-bridge");
  // Let go, the install's session goes on: a turn asked of it after runs in the plugin's folder.
  await expect(page.getByText("这条对话的项目已经不在了")).toHaveCount(0);
  const box = bot.getByRole("textbox", { name: /^给 DSH/ });
  await box.fill("cwd");
  await box.press("Enter");
  await expect.poll(async () => (await installs()).map((s) => [s.status, /^cwd: \S*aide-bridge /.test(s.result ?? "")]), { timeout: 60_000 }).toEqual([
    ["SESSION_STATUS_IDLE", true],
  ]);
  expect(await projects()).not.toContain("aide-dsh-bridge");
  await snap(page, "283-bot-install-after");
  // Still out of date (the stand-in installs nothing): still the one reminder.
  expect(await bridgeNotices(app)).toEqual([{ ...n, first: true }]);

  // Taking a session of DSH's over with it (工单 #315): it is too old to take files. Said where one is asked for, with
  // the way to the new one above the box, and none is taken, so none is lost without a word. Words still go.
  await bot.getByRole("button", { name: /全部对话/ }).click();
  await bot.getByRole("region", { name: "它自己的会话" }).getByRole("button", { name: /看一下 README/ }).click({ timeout: 30_000 });
  await page.getByRole("button", { name: "接管这个会话" }).click();
  await page.getByRole("dialog", { name: "开启接管？" }).getByRole("button", { name: "开启接管" }).click();
  const dock = page.locator(".dsh-dock");
  await expect(dock.getByRole("region", { name: "安装 Aide 插件" })).toBeVisible({ timeout: 30_000 });
  await dock.getByRole("button", { name: "更多", exact: true }).click();
  await page.getByRole("menuitem", { name: /^文件/ }).click();
  await expect(dock.locator(".composer").getByRole("alert")).toContainText("插件版本过旧，发不了附件");
  await dock.locator('input[data-attach="file"]').setInputFiles({ name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from("x") });
  await expect(dock.locator(".composer-file")).toHaveCount(0);
  await snap(page, "315-old-plugin");
  await page.getByRole("textbox", { name: "给 DSH 的消息" }).fill("只发文字");
  await page.getByRole("textbox", { name: "给 DSH 的消息" }).press("Enter");
  await expect(page.locator(".dsh-msg.user").filter({ hasText: "只发文字" })).toBeVisible({ timeout: 30_000 });
  await app.close();
});
