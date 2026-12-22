import { expect, test, type Page } from "@playwright/test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fixture, launch, onWindows, snap } from "./app";

// 工单 #306: 「未完成」 on the overview gathers the sessions whose last turn broke off, each with why: stopped by hand,
// its agent's process killed, its quota used up. 「继续」 goes on in the same session, one by one or several at once; one
// that can't be reached keeps its row and says so there; one the owner puts away stays away until it breaks off again.

test.beforeEach(() => test.setTimeout(4 * 60_000));

async function call(page: Page, method: string, body: object): Promise<any> {
  return page.evaluate(
    async ([m, b]) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${m}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(b) })).json(),
    [method, body] as const,
  );
}

const session = async (page: Page, id: string) => (await call(page, "ListSessions", {})).sessions.find((s: any) => s.sessionId === id);
const area = (page: Page) => page.getByRole("region", { name: "未完成" });
const rowOf = (page: Page, title: string) => area(page).getByRole("listitem").filter({ hasText: title });

/** Starts a session of the owner's own, as the new-session sheet does; its id. */
async function start(page: Page, title: string, prompt: string, on?: { machineId: string; projectId: string }): Promise<string> {
  const machineId = on?.machineId ?? (await call(page, "GetStatus", {})).localMachineId;
  const r = await call(page, "StartSession", { machineId, session: { idempotencyKey: title, agent: "gemini", projectId: on?.projectId ?? "demo", title, prompt } });
  return r.session.sessionId;
}

/** A turn at work, then stopped by the owner. */
async function stopped(page: Page, title: string, on?: { machineId: string; projectId: string }): Promise<string> {
  const id = await start(page, title, "say 开工了\nshell echo ready\nsleep 10m", on);
  await expect.poll(async () => (await session(page, id)).progress?.lastMessageExcerpt, { timeout: 60_000 }).toContain("开工了");
  await call(page, "InterruptSession", { sessionId: id });
  return id;
}

/** A turn at work whose agent's process is killed from outside. */
async function killed(page: Page, title: string): Promise<string> {
  const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "hmpid-")), "pid");
  const id = await start(page, title, `say 开工了\nshell echo $PPID > ${file}.new && mv ${file}.new ${file}\nsleep 10m`);
  await expect.poll(() => fs.existsSync(file), { timeout: 60_000 }).toBe(true);
  process.kill(Number(fs.readFileSync(file, "utf8")), "SIGKILL");
  return id;
}

/** What was asked of a session, from its events: the first prompt, and what went on with it. */
async function asked(page: Page, id: string): Promise<string[]> {
  const events = (await call(page, "ListSessionEvents", { sessionId: id })).events ?? [];
  return events.flatMap((e: any) => (e.userMessage ? [e.userMessage.text as string] : []));
}

const goOn = "继续刚才没做完的任务。";

test("stopped by hand, killed and out of quota are listed with why, and each goes on in its own session", async () => {
  test.skip(onWindows, "it kills an agent's process by the id its shell says");
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const ids: Record<string, string> = {
      停下的: await stopped(page, "停下的"),
      被杀的: await killed(page, "被杀的"),
      没额度的: await start(page, "没额度的", "say 开工了\nquota 2h"),
    };
    await expect(rowOf(page, "停下的")).toContainText("手动停止", { timeout: 60_000 });
    await expect(rowOf(page, "被杀的")).toContainText("进程退出", { timeout: 60_000 });
    await expect(rowOf(page, "没额度的")).toContainText("额度用完", { timeout: 60_000 });
    await expect(rowOf(page, "没额度的")).toContainText(/额度约 .*\d\d:\d\d 恢复/);
    // The newest first, each with its project and when; nothing of the inside.
    await expect(area(page).locator(".at b").nth(0)).toHaveText("没额度的");
    await expect(rowOf(page, "停下的")).toContainText("demo");
    await expect(rowOf(page, "停下的")).toContainText("刚刚");
    for (const raw of ["FAILURE_KIND", "signal", "exit status", "INTERRUPTED"]) await expect(area(page)).not.toContainText(raw);
    // Agents' own sessions are listed too, but only their agent goes on with them.
    await expect(rowOf(page, "限流")).toContainText("由 bot 派出，要它来接着做");
    await expect(rowOf(page, "限流").getByRole("button", { name: "继续" })).toHaveCount(0);
    // A step from the overview's top.
    await page.locator(".ov-tile.need").click();
    await snap(page, "306-listed");
    await page.emulateMedia({ colorScheme: "dark" });
    await snap(page, "306-listed-dark");
    await page.emulateMedia({ colorScheme: "light" });

    const before = (await call(page, "ListSessions", {})).sessions.length;
    for (const [title, id] of Object.entries(ids)) {
      await rowOf(page, title).getByRole("button", { name: "继续" }).click();
      await expect(rowOf(page, title)).toHaveCount(0, { timeout: 60_000 });
      // The same session, what it was asked first and then to go on.
      await expect.poll(async () => (await session(page, id)).status, { timeout: 60_000 }).toBe("SESSION_STATUS_IDLE");
      const texts = await asked(page, id);
      expect(texts).toHaveLength(2);
      expect(texts[0]).toContain("say 开工了");
      expect(texts[1]).toBe(goOn);
      // The agent resumed its own conversation: the turns before are in it.
      await call(page, "SendMessage", { sessionId: id, text: "history" });
      await expect.poll(async () => (await session(page, id)).progress?.lastMessageExcerpt, { timeout: 60_000 }).toMatch(/history: [2-9] turns/);
    }
    expect((await call(page, "ListSessions", {})).sessions.length).toBe(before);
  } finally {
    await app.close();
  }
});

test("several go on at once; one the machine resumes by itself waits, with its time and no 继续", async () => {
  test.skip(onWindows, "it kills an agent's process by the id its shell says");
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const machineId: string = (await call(page, "GetStatus", {})).localMachineId;
    const titles = ["批量一", "批量二", "批量三"];
    const ids = [await stopped(page, titles[0]), await killed(page, titles[1]), await start(page, titles[2], "quota 2h")];
    await expect(rowOf(page, titles[2])).toContainText("额度用完", { timeout: 60_000 });
    await area(page).getByRole("button", { name: "全选" }).click();
    for (const title of titles) await expect(rowOf(page, title).getByRole("checkbox")).toHaveAttribute("aria-checked", "true");
    const button = area(page).getByRole("button", { name: /继续所选/ });
    await expect(button).toContainText("3");
    await snap(page, "306-selected");
    await button.click();
    await expect(page.getByRole("status").filter({ hasText: "已让 3 个会话接着做" })).toBeVisible({ timeout: 60_000 });
    for (const title of titles) await expect(rowOf(page, title)).toHaveCount(0);
    for (const id of ids) await expect.poll(() => asked(page, id), { timeout: 60_000 }).toHaveLength(2);

    // With the owner's auto-resume on: that one is the machine's to go on with, neither one by one nor among several.
    await call(page, "SetQuotaRecoveryPolicy", { machineId, policy: { agent: "gemini", autoResumeOnReset: true } });
    await start(page, "自己会续的", "quota 2h");
    const waits = rowOf(page, "自己会续的");
    await expect(waits).toContainText(/等待自动续跑（(\d+月\d+日 )?\d\d:\d\d）/, { timeout: 60_000 });
    await expect(waits.getByRole("button", { name: "继续" })).toHaveCount(0);
    await expect(waits.getByRole("checkbox")).toHaveCount(0);
    await stopped(page, "又停下的");
    await stopped(page, "也停下的");
    await expect(rowOf(page, "也停下的")).toBeVisible({ timeout: 60_000 });
    await area(page).getByRole("button", { name: "全选" }).click();
    await expect(button).toContainText("2");
    await snap(page, "306-auto-resume");
    await button.click();
    await expect(rowOf(page, "又停下的")).toHaveCount(0, { timeout: 60_000 });
    await expect(rowOf(page, "也停下的")).toHaveCount(0);
    await expect(waits).toHaveCount(1);
  } finally {
    await app.close();
  }
});

test("one put away stays away, undone or until it breaks off again; the session keeps its mark", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const id = await start(page, "先不管的", "fail connection reset by peer");
    const row = rowOf(page, "先不管的");
    await expect(row).toBeVisible({ timeout: 60_000 });
    const tile = page.locator(".ov-tile.need b");
    const n = Number(await tile.innerText());
    await row.getByRole("button", { name: "忽略" }).click();
    await expect(row).toHaveCount(0);
    await expect(tile).toHaveText(String(n - 1)); // no longer waiting on the owner either
    await page.getByRole("status").filter({ hasText: "已忽略「先不管的」" }).getByRole("button", { name: "撤销" }).click();
    await expect(row).toHaveCount(1);
    await row.getByRole("button", { name: "忽略" }).click();
    await expect(row).toHaveCount(0);
    const s = await session(page, id);
    expect(s.interruptionDismissed).toBe(true);
    expect(s.progress.lastFailure.kind).toBeTruthy(); // the session still tells it
    await page.reload(); // kept by its machine, not by this window
    await expect(area(page)).toBeVisible({ timeout: 30_000 });
    await expect(row).toHaveCount(0);

    await call(page, "SendMessage", { sessionId: id, text: "quota 2h" });
    await expect(row).toContainText("额度用完", { timeout: 60_000 });
  } finally {
    await app.close();
  }
});

test("one whose machine can't be reached keeps its row and says why there; back, it goes on once", async () => {
  test.skip(onWindows, "it freezes the other machine by its process group");
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const work = (await call(page, "ListMachines", {})).machines.find((m: any) => m.machineName === "work-mac");
    const id = await stopped(page, "在另一台上停下的", { machineId: work.machineId, projectId: "billing" });
    const row = rowOf(page, "在另一台上停下的");
    await expect(row).toContainText("手动停止", { timeout: 60_000 });
    await expect(row).toContainText("work-mac");
    process.kill(-fixture.otherMac, "SIGSTOP");
    try {
      await expect(row).toContainText("work-mac 现在连不上", { timeout: 90_000 });
      await row.getByRole("button", { name: "继续" }).click();
      await expect(row.getByRole("alert")).toHaveText("连不上 work-mac，这次没有做成，等它连上再试", { timeout: 90_000 });
      await expect(row.getByRole("button", { name: "继续" })).toBeEnabled();
      await snap(page, "306-offline");
    } finally {
      process.kill(-fixture.otherMac, "SIGCONT");
    }
    await expect(page.locator(".ov-warn")).toHaveCount(0, { timeout: 90_000 });
    await row.getByRole("button", { name: "继续" }).click();
    await expect(row).toHaveCount(0, { timeout: 60_000 });
    await expect.poll(() => asked(page, id), { timeout: 60_000 }).toEqual([expect.stringContaining("开工了"), goOn]);
  } finally {
    await app.close();
  }
});
