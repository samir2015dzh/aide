import { expect, test, type Page } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 工单 #276: a local coding session whose agent leaves work running in the background between turns. Its row in the
// list says so (「后台 · 1」), its page under the title says what still runs and what happens then; when the work ends
// the session goes on by itself, a divider in the conversation telling the turn it began and what ended, and the chip
// and the tip are gone. Work that stops with its process instead is told in an orange card. The scripted fake agent
// stands in for Claude Code (background <d> <w>: work w, running for d).

/** A Local API call from the app's page, as its own screens make them. */
async function call(page: Page, method: string, body: object): Promise<Record<string, unknown>> {
  return page.evaluate(
    async ({ method, body }) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })).json(),
    { method, body },
  );
}

/** Starts a session of the owner's own, from the app, as its new-session sheet does; its id. */
async function start(page: Page, title: string, prompt: string): Promise<string> {
  const st = await call(page, "GetStatus", {});
  const r = await call(page, "StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "claude", projectId: "demo", title, prompt } });
  return (r.session as { sessionId: string }).sessionId;
}

test("a session waiting on its background work shows it, then goes on by itself when the work ends", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const title = "点检项目工单 #10";
    await start(page, title, "say set the check up\nbackground 25s verify at 21:00");

    // Its row: no mark (it is idle), the chip in its place.
    const list = await sessionList(page);
    const row = list.getByRole("listitem").filter({ hasText: title });
    const chip = row.locator(".bgchip");
    await expect(chip).toHaveText("后台 · 1", { timeout: 30_000 });
    await expect(chip).toHaveAttribute("title", "verify at 21:00");

    // Its page: the state under the title, and the tip under the header.
    await row.click();
    await expect(page.getByRole("heading", { name: title })).toBeVisible();
    await expect(page.locator(".ctool .shead-line")).toHaveText(/^空闲 · 后台等待 1 项 · /);
    const tip = page.locator(".bgtip");
    await expect(tip).toContainText("后台还在跑：verify at 21:00");
    await expect(tip).toContainText("跑完会话会自己接着做。这段时间进程保留，最长 2 小时。");
    await snap(page, "276-waiting");

    // The work ends: the session runs a turn by itself, told in the conversation; the chip and the tip go.
    const woken = page.locator(".wdiv");
    await expect(woken.locator(".wdiv-l")).toHaveText("后台任务结束，自动续跑 · 第 2 轮", { timeout: 60_000 });
    await expect(woken.locator(".wdiv-by")).toHaveText("verify at 21:00 completed");
    await expect(page.locator(".dmain")).toContainText("woke: verify at 21:00", { timeout: 30_000 });
    await expect(chip).toHaveCount(0);
    await expect(tip).toHaveCount(0);
    await expect(page.locator(".ctool .shead-line")).toHaveText(/^空闲 · /);
    await snap(page, "276-woken");
  } finally {
    await app.close();
  }
});

test("work that stops with its process is told in the conversation, and the chip goes", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const title = "夜间巡检";
    const id = await start(page, title, "say watching it\nbackground 1h watch the build");
    const list = await sessionList(page);
    const row = list.getByRole("listitem").filter({ hasText: title });
    await expect(row.locator(".bgchip")).toHaveText("后台 · 1", { timeout: 30_000 });
    await row.click();
    await expect(page.locator(".bgtip")).toContainText("后台还在跑：watch the build");

    // Stopped while idle, as the app's stop does (工单 #243): its process let go with the work.
    await call(page, "InterruptSession", { sessionId: id });
    const card = page.locator(".bgstop");
    await expect(card.locator("b")).toHaveText("后台任务随进程停止，不会再唤醒会话", { timeout: 30_000 });
    await expect(card.locator("span")).toHaveText("watch the build · 进程已停止。要继续就发一条消息。");
    await expect(page.locator(".bgtip")).toHaveCount(0);
    await expect(row.locator(".bgchip")).toHaveCount(0);
    await snap(page, "276-stopped");
  } finally {
    await app.close();
  }
});
