import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 工单 #293: a session that stopped on its agent's quota says, where it tells the failure, when the quota comes back
// (an exact time as such; an estimate apart, in other words and type, with what it is) and whether the machine goes on
// by itself then: 「已安排自动续跑（HH:MM）」 with the owner's policy on, else 「未开启自动续跑」 and the way to the
// setting. The scripted fake agent stands in for Claude Code: `quota 2h` is a usage limit it says resets in two hours;
// `fail you've hit your limit` one it says nothing of when.

async function call(page: Page, method: string, body: object): Promise<any> {
  return page.evaluate(
    async ([m, b]) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${m}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(b) })).json(),
    [method, body] as const,
  );
}

/** Starts a session of the owner's own, from the app, as its new-session sheet does; its id. */
async function start(page: Page, machineId: string, title: string, prompt: string): Promise<string> {
  const r = await call(page, "StartSession", { machineId, session: { idempotencyKey: title, agent: "claude", projectId: "demo", title, prompt } });
  return r.session.sessionId;
}

async function open(page: Page, title: string) {
  const list = await sessionList(page);
  const row = list.getByRole("listitem").filter({ hasText: title });
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.click();
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
}

const clock = (d: Date) => `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;

test("a quota failure says when the quota is back, exact or estimated, and whether it resumes by itself", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const st = await call(page, "GetStatus", {});
    const machineId: string = st.localMachineId;

    // The agent says when; auto-resume is off (the default).
    const exact = "额度用完（确切）";
    const before = new Date();
    await start(page, machineId, exact, "quota 2h");
    await open(page, exact);
    const card = page.locator(".qcard");
    const reset = card.getByTestId("failure-reset");
    await expect(reset).toHaveText(/^额度约 (\d+月\d+日 )?\d\d:\d\d 恢复$/, { timeout: 30_000 });
    // Two hours on, to the minute (the turn ended a moment after `before`).
    const shown = (await reset.textContent())!.match(/(\d\d:\d\d)/)![1];
    const twoHours = [new Date(before.getTime() + 2 * 3600_000), new Date(Date.now() + 2 * 3600_000)].map(clock);
    expect(twoHours).toContain(shown);
    await expect(reset).toHaveAttribute("data-estimate", "no");
    await expect(card).not.toContainText("估算");
    const resume = card.getByTestId("failure-resume");
    await expect(resume).toContainText("未开启自动续跑");
    await snap(page, "293-exact-off");

    // The way to the setting: the settings window's quota section, on this machine's agent.
    const [win] = await Promise.all([app.waitForEvent("window"), resume.getByRole("button", { name: "去设置开启" }).click()]);
    await win.waitForLoadState();
    const section = win.getByTestId("quota-recovery");
    await expect(section.getByRole("switch", { name: "等待配额重置后自动恢复" })).toBeVisible({ timeout: 30_000 });
    await expect(section.locator(".quota-pick").nth(1)).toContainText("Claude Code");
    await win.close();

    // With the owner's policy on, and nothing said of when: an estimate, told as one, and the resume scheduled.
    await call(page, "SetQuotaRecoveryPolicy", { machineId, policy: { agent: "claude", autoResumeOnReset: true } });
    const guess = "额度用完（估算）";
    await start(page, machineId, guess, "fail you've hit your limit");
    await open(page, guess);
    const reset2 = card.getByTestId("failure-reset");
    await expect(reset2).toHaveText(/^额度预计 (\d+月\d+日 )?\d\d:\d\d 前后恢复（估算）$/, { timeout: 30_000 });
    await expect(reset2).toHaveAttribute("data-estimate", "yes");
    await expect(reset2).toHaveCSS("font-style", "italic");
    await expect(card).toContainText("Claude Code 没说额度何时恢复，这是估算，以实际为准。");
    await expect(card.getByTestId("failure-resume")).toHaveText(/^已安排自动续跑（(\d+月\d+日 )?\d\d:\d\d）$/, { timeout: 30_000 });
    await expect(card.getByRole("button", { name: "去设置开启" })).toHaveCount(0);
    await snap(page, "293-estimate-on");

    // The exact one stays exact, its line apart from the estimate's.
    await open(page, exact);
    await expect(card.getByTestId("failure-reset")).toHaveCSS("font-style", "normal");
  } finally {
    await app.close();
  }
});

test("a turn waiting to retry after a rate limit says when it retries (工单 #293 #4)", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const st = await call(page, "GetStatus", {});
    const title = "限流重试";
    const id = await start(page, st.localMachineId, title, "fail-times 1 Selected model is at capacity. Please try a different model.\nsay done");
    await open(page, title);
    const at = page.getByTestId("failure-retry-at");
    await expect(at).toHaveText(/^(\d+月\d+日 )?\d\d:\d\d 自动重试$/, { timeout: 30_000 });
    await snap(page, "293-retry");
    await call(page, "InterruptSession", { sessionId: id });
  } finally {
    await app.close();
  }
});
