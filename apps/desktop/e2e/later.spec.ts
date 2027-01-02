import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { fixture, launch, navTo, openFromSearch, sessionList, snap } from "./app";

// 稍后再看: a session put off leaves what needs the owner, folded in a group of its own on the overview, and comes back
// by itself. The fixture's: 选颜色 asks, 限流 failed, 写 hello is done.

type Hook = { notifications(): { id: string; title: string; body: string; click(): void }[] };
const posted = (app: ElectronApplication) =>
  app.evaluate(() => (globalThis as unknown as { aideTest: Hook }).aideTest.notifications().map((n) => ({ id: n.id, title: n.title, body: n.body })));

/** The next native menu answers id; what it offered is kept, for menuItems. */
async function answerMenuKeeping(app: ElectronApplication, id: string) {
  await app.evaluate(({ ipcMain }, id) => {
    ipcMain.removeHandler("popup-menu");
    ipcMain.handle("popup-menu", (_e, items) => ((globalThis as unknown as { shownMenu: unknown }).shownMenu = items, id));
  }, id);
}
const menuItems = (app: ElectronApplication): Promise<{ id?: string; label?: string }[]> => app.evaluate(() => (globalThis as unknown as { shownMenu: [] }).shownMenu);

/** Puts a session off until a while from now, as another device of the owner would; taken back without one. */
const putOff = (page: Page, title: string, ms?: number) =>
  page.evaluate(async ([sessionId, until]) => {
    const r = await fetch("app://aide/api/aide.local.v1.LocalService/SetSessionLater", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ sessionId, until }) });
    if (!r.ok) throw new Error(await r.text());
  }, [fixture.sessions[title], ms === undefined ? undefined : new Date(Date.now() + ms).toISOString()]);

for (const dark of [false, true]) {
  test(`put off from a row's ⋯, it leaves what needs the owner; 现在就看 brings it back (${dark ? "dark" : "light"})`, async () => {
    const { app, page } = await launch(undefined, { dark });
    const shot = (name: string) => snap(page, `later-${name}${dark ? "-dark" : ""}`);
    const needs = page.getByRole("region", { name: "需要你处理" });
    const tile = page.locator(".ov-tile.need b");
    await expect(needs).toContainText("选颜色");
    const before = Number(await tile.textContent());
    await expect(page.locator("#ov-later")).toHaveCount(0);

    const list = await sessionList(page);
    const row = list.getByRole("listitem").filter({ hasText: /^选颜色/ });
    await expect(row.getByRole("img", { name: "等回答" })).toBeVisible();
    await row.hover();
    await row.getByRole("button", { name: "更多操作" }).click();
    await page.getByRole("menu", { name: "更多操作" }).getByRole("menuitem", { name: "稍后再看" }).click();
    const times = page.getByRole("menu", { name: "稍后再看" });
    const offered = await times.getByRole("menuitem").allTextContents();
    // This evening only while it is still to come.
    expect(offered.filter((x) => x !== "今晚 8 点")).toEqual(["1 小时后", "明天早上 9 点", "下周一早上 9 点"]);
    await shot("times");
    await times.getByRole("menuitem", { name: "明天早上 9 点" }).click();
    await expect(page.getByText("「选颜色」先放一放，明天 09:00 回来")).toBeVisible();
    await expect(list.getByRole("group", { name: "需要你处理" })).not.toContainText("选颜色");
    await expect(row.getByRole("img", { name: "明天 09:00 回来" })).toBeVisible();
    await page.mouse.move(0, 0);
    await shot("list");

    // The overview: one less to see to, and the group, folded until asked for.
    await navTo(page, /^概览/);
    await expect(tile).toHaveText(String(before - 1));
    await expect(needs.getByRole("listitem").filter({ hasText: "选颜色" })).toHaveCount(0);
    const group = page.locator("#ov-later");
    await expect(group.locator("summary")).toHaveText("稍后再看· 1");
    await expect(group.getByRole("listitem")).toBeHidden();
    await group.locator("summary").click();
    await expect(group.getByRole("listitem")).toContainText("明天 09:00 回来");
    await group.scrollIntoViewIfNeeded();
    await shot("overview");

    // A right-click: 现在就看 takes it back.
    const again = await sessionList(page);
    await answerMenuKeeping(app, "lookNow");
    await again.getByRole("listitem").filter({ hasText: /^选颜色/ }).click({ button: "right" });
    await expect(again.getByRole("group", { name: "需要你处理" })).toContainText("选颜色");
    expect(await menuItems(app)).toContainEqual({ id: "lookNow", label: "现在就看" });
    await app.close();
  });
}

test("from the session's page, its row beside is a quiet clock with the time; a press in the group takes it back", async () => {
  const { app, page } = await launch();
  await openFromSearch(page, "写 hello");
  const more = page.locator(".ctool").getByRole("button", { name: "更多", exact: true });
  await more.click();
  await page.getByRole("menuitem", { name: "稍后再看" }).click();
  await page.getByRole("menu", { name: "稍后再看" }).getByRole("menuitem", { name: "明天早上 9 点" }).click();
  const beside = page.locator(".sesslist-row").filter({ hasText: "写 hello" });
  await expect(beside).toHaveClass(/later/);
  await expect(beside.locator(".sesslist-time")).toHaveText("明天 09:00");
  // Another in front, so the row is seen as the quiet one it is.
  await page.locator(".sesslist-row").filter({ hasText: "限流" }).click();
  await snap(page, "later-beside");
  // What was done on its page is undone there too.
  await page.locator(".sesslist-row").filter({ hasText: "写 hello" }).click();
  await more.click();
  await page.getByRole("menuitem", { name: "现在就看" }).click();
  await expect(beside).not.toHaveClass(/later/);

  await putOff(page, "写 hello", 3600_000);
  await navTo(page, /^概览/);
  const group = page.locator("#ov-later");
  await group.locator("summary").click();
  await group.getByRole("button", { name: "现在就看" }).click();
  await expect(group).toHaveCount(0);
  await app.close();
});

test("its time come, it needs the owner again, saying why, and is told of once; opening it ends that", async () => {
  const { app, page } = await launch();
  const id = `session-later-${fixture.sessions["限流"]}`;
  const needs = page.getByRole("region", { name: "需要你处理" });
  const unfinished = page.getByRole("region", { name: "未完成" });
  await expect(unfinished).toContainText("限流");
  await putOff(page, "限流", 4000);
  await expect(page.locator("#ov-later summary")).toHaveText("稍后再看· 1");
  await expect(unfinished.getByRole("listitem").filter({ hasText: "限流" })).toHaveCount(0);
  expect((await posted(app)).map((n) => n.id)).not.toContain(id);

  const row = needs.getByRole("listitem").filter({ hasText: "限流" });
  await expect(row).toContainText("到点了，该看了", { timeout: 20_000 });
  await expect(page.locator("#ov-later")).toHaveCount(0);
  await expect.poll(() => posted(app)).toContainEqual({ id, title: "稍后再看", body: "限流" });
  await snap(page, "later-due");

  // In the list of every session too, one that had only finished says why.
  await putOff(page, "写 hello", 1000);
  const list = await sessionList(page);
  await expect(list.getByRole("group", { name: "需要你处理" }).getByRole("listitem").filter({ hasText: /^写 hello/ }).getByRole("img", { name: "到点了，该看了" })).toBeVisible({ timeout: 20_000 });
  await putOff(page, "写 hello");

  // The notification opens it, as every other one: it is due no more, and its notification goes.
  await app.evaluate((_e, id) => (globalThis as unknown as { aideTest: Hook }).aideTest.notifications().find((n) => n.id === id)?.click(), id);
  await expect(page.locator(".ctool .shead h2")).toHaveText("限流");
  await expect.poll(async () => (await posted(app)).map((n) => n.id)).not.toContain(id);
  await navTo(page, /^概览/);
  await expect(unfinished).toContainText("限流");
  await expect(row).toHaveCount(0);
  await app.close();
});
