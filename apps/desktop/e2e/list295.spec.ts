import { expect, test, type ElectronApplication } from "@playwright/test";
import { cli, launch, sessionList, snap } from "./app";

// 工单 #292 条目 2、5 and #295 条目 1、3, on the list of every session (全部任务) with a second machine, work-mac, whose
// project billing has two sessions done; this Mac's demo has the fixture's (写 hello done, 选颜色 asking, 限流 failed,
// 崩溃 crashed, 跑很久 running).

/** The next native menu answers id; what it offered is kept, for menuItems. */
async function answerMenuKeeping(app: ElectronApplication, id: string) {
  await app.evaluate(({ ipcMain }, id) => {
    ipcMain.removeHandler("popup-menu");
    ipcMain.handle("popup-menu", (_e, items) => ((globalThis as unknown as { shownMenu: unknown }).shownMenu = items, id));
  }, id);
}

async function menuItems(app: ElectronApplication): Promise<{ id?: string; label?: string; enabled?: boolean }[]> {
  return app.evaluate(() => (globalThis as unknown as { shownMenu: [] }).shownMenu);
}

test("a row on another machine says which inline, nothing else of it changed (工单 #292 条目 2)", async () => {
  const { app, page } = await launch();
  const list = await sessionList(page);
  const row = (title: string) => list.getByRole("listitem").filter({ hasText: new RegExp(`^${title}`) });
  await expect(row("在另一台 Mac 上").locator(".smach")).toHaveText("work-mac");
  await expect(row("写 hello").locator(".smach")).toHaveCount(0); // this computer's go without (所有者 2026-12-30)
  // In the title's line, after the title: the rest of the row as it was (its marks, its ⋯), the groups too (by state).
  await expect(row("在另一台 Mac 上").locator(".sl1 > *")).toHaveClass([/stitle/, /smach/, /smeta/, /rowact/]);
  await expect(list.getByRole("group", { name: "已结束" })).toContainText("在另一台 Mac 上");
  // With the metadata line shown, it is as it was: who sent it, to which agent, the project, the time.
  await page.getByRole("button", { name: "视图选项" }).click();
  await page.getByRole("menu", { name: "视图选项" }).getByRole("menuitem", { name: /显示/ }).hover();
  await page.getByRole("menu", { name: "显示" }).getByRole("menuitemcheckbox", { name: "元数据" }).click();
  await expect(row("在另一台 Mac 上").locator(".sl2 > *")).toHaveClass([/sl2t/, /stime/]);
  await expect(row("在另一台 Mac 上").locator(".sl2t")).toHaveText(/ → .+ · billing$/);
  await expect(row("在另一台 Mac 上").locator(".smach")).toHaveText("work-mac");
  await snap(page, "list295-machine");
  await app.close();
});

test("置顶: from the row's ⋯ or its right-click, kept by the machine, above every group (工单 #295 条目 1)", async () => {
  let { app, page } = await launch();
  let list = await sessionList(page);
  const row = (title: string) => list.getByRole("listitem").filter({ hasText: new RegExp(`^${title}`) });
  const pinned = () => list.getByRole("group", { name: "已置顶" });

  await row("写 hello").hover();
  await row("写 hello").getByRole("button", { name: "更多操作" }).click();
  // Beside archiving.
  const labels = await page.getByRole("menu", { name: "更多操作" }).getByRole("menuitem").allTextContents();
  expect(labels.slice(labels.indexOf("置顶"), labels.indexOf("置顶") + 2)).toEqual(["置顶", "归档"]);
  await page.getByRole("menu", { name: "更多操作" }).getByRole("menuitem", { name: "置顶" }).click();
  await expect(pinned()).toContainText("写 hello");
  await expect(list.getByRole("group").first()).toHaveAttribute("aria-label", "已置顶");
  await expect(list.getByRole("group", { name: "已结束" })).not.toContainText("写 hello");

  // A right-click: the native menu, 置顶 beside 归档.
  await answerMenuKeeping(app, "pin");
  await row("在另一台 Mac 上").click({ button: "right" });
  await expect(pinned()).toContainText("在另一台 Mac 上");
  const items = (await menuItems(app)).map((x) => x.id).filter(Boolean);
  expect(items.slice(items.indexOf("pin"), items.indexOf("pin") + 2)).toEqual(["pin", "archive"]);
  await snap(page, "list295-pinned");

  // Kept by the machines: a new window (a new profile) has them pinned.
  await app.close();
  ({ app, page } = await launch());
  list = await sessionList(page);
  await expect(pinned().getByRole("listitem")).toHaveCount(2);

  // 取消置顶: back in its group.
  for (const title of ["写 hello", "在另一台 Mac 上"]) {
    await row(title).hover();
    await row(title).getByRole("button", { name: "更多操作" }).click();
    await page.getByRole("menu", { name: "更多操作" }).getByRole("menuitem", { name: "取消置顶" }).click();
    await expect(pinned().getByRole("listitem").filter({ hasText: title })).toHaveCount(0);
  }
  await expect(pinned()).toHaveCount(0);
  await expect(list.getByRole("group", { name: "已结束" })).toContainText("写 hello");
  await app.close();
});

test("归档该项目全部已完成, from a project's group: its finished ones go, its unfinished and the other project's stay (工单 #292 条目 5)", async () => {
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "收尾一", "--prompt", "say 好了", "--wait");
  const { app, page } = await launch();
  const list = await sessionList(page);
  const row = (title: string) => list.getByRole("listitem").filter({ hasText: new RegExp(`^${title}`) });
  await page.getByRole("button", { name: "视图选项" }).click();
  await page.getByRole("menu", { name: "视图选项" }).getByRole("menuitem", { name: /分组/ }).hover();
  await page.getByRole("menu", { name: "分组" }).getByRole("menuitemradio", { name: "按项目" }).click();
  await expect(list.getByRole("group", { name: "demo" })).toContainText("收尾一");

  await answerMenuKeeping(app, "archiveDone");
  await list.getByRole("group", { name: "demo" }).getByRole("button", { name: "项目「demo」的操作" }).click();
  await expect(page.getByText(/^已归档 2 个已完成的会话/)).toBeVisible();
  expect(await menuItems(app)).toEqual([{ id: "archiveDone", label: "归档该项目全部已完成（2）", enabled: true }]);
  for (const gone of ["写 hello", "收尾一"]) await expect(row(gone)).toHaveCount(0);
  for (const kept of ["选颜色", "跑很久", "崩溃", "限流", "在另一台 Mac 上", "也在另一台 Mac 上"]) await expect(row(kept)).toHaveCount(1);
  await snap(page, "list295-project-archived");

  // Nothing finished left there: the entry says so, and takes nothing.
  await answerMenuKeeping(app, "");
  await list.getByRole("group", { name: "demo" }).getByRole("button", { name: "项目「demo」的操作" }).click();
  await expect.poll(() => menuItems(app)).toEqual([{ id: "archiveDone", label: "归档该项目全部已完成（0）", enabled: false }]);

  // The line undoes it, as 归档全部已完成's does; the other project's own menu, from a right-click on its header.
  await page.getByRole("button", { name: "撤销" }).click();
  await expect(row("收尾一")).toHaveCount(1);
  await answerMenuKeeping(app, "");
  await list.getByRole("group", { name: "billing" }).getByRole("button", { name: /^billing/ }).click({ button: "right" });
  await expect.poll(() => menuItems(app)).toEqual([{ id: "archiveDone", label: "归档该项目全部已完成（2）", enabled: true }]);
  await app.close();
});

test("下一个待处理: from the session page and ⌘2, through what asks and what failed, never a result not opened (工单 #295 条目 3)", async () => {
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "新结果未看", "--prompt", "say 好了", "--wait");
  const { app, page } = await launch();
  const list = await sessionList(page);
  const title = page.locator(".ctool .shead h2");
  const next = page.getByRole("button", { name: "下一个待处理" });
  await list.getByRole("listitem").filter({ hasText: "选颜色" }).click();
  await expect(title).toHaveText("选颜色");
  // Where it goes, and how many others wait.
  await expect(next).toHaveAttribute("title", /^下一个待处理：「崩溃」/);
  await expect(next.locator(".tb-badge")).toHaveText("2");
  await snap(page, "list295-next");
  const seen: string[] = [];
  for (let i = 0; i < 3; i++) {
    await next.click();
    await expect(title).not.toHaveText(seen.at(-1) ?? "选颜色");
    seen.push((await title.textContent()) ?? "");
  }
  // Those asking first, then those that failed, the latest first; round to the first.
  expect(seen).toEqual(["崩溃", "限流", "选颜色"]);

  // ⌘2 (View menu) goes the same way.
  const item = await app.evaluate(({ Menu }) => {
    const m = Menu.getApplicationMenu()?.getMenuItemById("nextAttention");
    m?.click();
    return m?.accelerator;
  });
  expect(item).toBe("CmdOrCtrl+2");
  await expect(title).toHaveText("崩溃");

  // From a session not in the queue: the first; the list stays beside, to go back to.
  await list.getByRole("listitem").filter({ hasText: "新结果未看" }).click();
  await expect(title).toHaveText("新结果未看");
  await next.click();
  await expect(title).toHaveText("选颜色");
  await expect(list).toBeVisible();
  await app.close();
});
