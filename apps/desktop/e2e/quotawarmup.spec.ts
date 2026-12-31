import { expect, test, type Page } from "@playwright/test";
import { launch, snap } from "./app";

// 工单 #222: a coding agent's automatic quota warm-up, on its settings page beside its defaults (#220). Turned on, it
// warms at each reset of its windows unless told otherwise, and says how it stands — here, with no usage reading in
// this world, that it waits for one, why in words, and that its daily times still go (工单 #278). Its daily times are kept, a time
// that isn't one is refused in place, and all of it is read back from the machine; off, it says nothing more.

async function warmup(page: Page) {
  return page.evaluate(async () => {
    const r = await fetch("app://aide/api/aide.local.v1.LocalService/ListMachines", { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
    const ms = ((await r.json()).machines ?? []) as { status?: { agents?: { name: string; quotaWarmup?: { enabled?: boolean; onReset?: boolean; dailyTimes?: string[]; state?: string; reason?: string } }[] } }[];
    for (const m of ms) for (const a of m.status?.agents ?? []) if (a.name === "claude") return a.quotaWarmup ?? null;
    return null;
  });
}

test("Claude Code's automatic warm-up: on at each reset, waiting for a reading, daily times kept, a bad time refused, off", async () => {
  const { page } = await launch();
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("button", { name: /^Claude Code/ }).first().click({ timeout: 30_000 });
  await page.getByRole("region", { name: /^Claude Code/ }).getByRole("button", { name: "设置", exact: true }).click();
  const settings = page.getByRole("region", { name: /^Claude Code.* 的设置$/ });
  const section = settings.getByRole("region", { name: "自动预热" });
  await section.scrollIntoViewIfNeeded();
  // One line on what it does; the rest, what it uses among it, behind 说明….
  await expect(section.getByText("让它从那时起算")).toBeVisible();
  await expect(section.getByText("最便宜的模型")).toBeHidden();
  await section.getByText("说明…").click();
  await expect(section.getByText("最便宜的模型")).toBeVisible();
  await expect(section).toContainText("每次预热会用掉一点额度");
  const sw = section.getByRole("switch", { name: "自动预热" });
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await expect(section.getByRole("status")).toHaveCount(0);

  // On: at each reset, by default; with no reading here it waits for one, said in place.
  await sw.click();
  await expect(page.locator(".toast")).toContainText("已开启自动预热");
  await expect(sw).toHaveAttribute("aria-checked", "true");
  await expect(section.getByRole("checkbox", { name: "5 小时或每周额度刷新时" })).toHaveAttribute("aria-checked", "true");
  // 工单 #278: why, in words — not a bare English fallback: here every source of Claude Code's usage said it has none
  // to read, what each said folded under 原始信息.
  await expect(section.getByRole("status")).toHaveText("等读数：它的用量读不到", { timeout: 90_000 });
  await expect.poll(() => warmup(page)).toMatchObject({ enabled: true, onReset: true, state: "waiting_reading", reason: "read_failed" });
  await section.getByText("原始信息").click();
  await expect(section.locator(".qw-raw")).toContainText("usage endpoint");

  // Daily times: kept, as the machine reads them back.
  const times = section.getByRole("textbox", { name: "每天这些时刻" });
  await times.fill("13:00, 07:30");
  await section.getByRole("button", { name: "保存时刻" }).click();
  await expect(page.locator(".toast")).toContainText("预热设置已保存");
  await expect.poll(async () => (await warmup(page))?.dailyTimes).toEqual(["07:30", "13:00"]);
  // Waiting for a reading holds back no daily time, and it says so (工单 #278).
  await expect(section.getByRole("status")).toHaveText("等读数：它的用量读不到；每日定时照常发");
  // Saved: nothing left to save, in whatever order they were typed.
  await expect(section.getByRole("button", { name: "保存时刻" })).toHaveCount(0);
  await snap(page, "quotawarmup-on");

  // A time that isn't one: refused in place, nothing changed.
  await times.fill("25:00");
  await times.press("Enter");
  await expect(section.getByRole("alert")).toContainText("25:00");
  expect((await warmup(page))?.dailyTimes).toEqual(["07:30", "13:00"]);

  // Off.
  await sw.click();
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await expect(section.getByRole("status")).toHaveCount(0);
  await expect.poll(async () => (await warmup(page))?.enabled ?? false).toBe(false);
});
