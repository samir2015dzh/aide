import { expect, test } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// Continue On (工单 #250): 迁移我, a session on this Mac (two turns, a change not committed), goes on on work-mac from
// its row's ⋯ menu: the owner's other machines listed beside it, lab-mac greyed with why (no project of the
// repository there). Moved, this Mac's page says where it went on and opens it; that one says where it came from,
// has the conversation, and takes a turn there. Its page's toolbar offers the same menu.

test.describe.configure({ timeout: 240_000 });

test("a session goes on on another machine from its menu: the machines, one greyed with why; then each page points to the other", async () => {
  const { app, page } = await launch();
  try {
    const list = await sessionList(page);
    const row = list.getByRole("listitem").filter({ hasText: "迁移我" });
    await row.click();
    await expect(page.locator(".ctitle h2")).toHaveText("迁移我");

    // Its page's 更多 menu: the same menu, put away with Esc.
    const tools = page.getByRole("button", { name: "更多", exact: true }).first();
    await tools.click();
    await page.getByRole("menuitem", { name: "在其他机器上继续…" }).click();
    let menu = page.getByRole("menu", { name: "在其他机器上继续" });
    await expect(menu.getByRole("menuitem", { name: /work-mac/ })).toBeEnabled({ timeout: 30_000 });
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);

    // The row's ⋯ menu: "在…上继续 ›", the machines beside it.
    await row.hover();
    await row.getByRole("button", { name: "更多操作" }).click();
    const more = page.getByRole("menu", { name: "更多操作" });
    await expect(more.getByRole("menuitem")).toHaveText(["重命名", "在…上继续", "稍后再看", "置顶", "归档", "删除…"]);
    await more.getByRole("menuitem", { name: "在…上继续" }).click();
    menu = page.getByRole("menu", { name: "在其他机器上继续" });
    await expect(menu).toContainText("把「迁移我」移到");
    const lab = menu.getByRole("menuitem", { name: /lab-mac/ });
    const work = menu.getByRole("menuitem", { name: /work-mac/ });
    await expect(work).toBeEnabled({ timeout: 30_000 });
    await expect(lab).toBeDisabled();
    await expect(lab).toContainText("那台机器上没有这个仓库的项目");
    await snap(page, "continue-on-menu");

    await work.click();
    const moved = page.getByTestId("session-continued-to");
    await expect(moved).toContainText("已在 work-mac 上继续", { timeout: 120_000 });
    await expect(moved).toContainText("这里的任务已归档，只读");
    await expect(page.getByRole("button", { name: "取消归档" })).toHaveCount(0); // it goes on there, not here again
    await tools.click();
    await expect(page.getByRole("menuitem", { name: "重启引擎进程" })).toBeVisible();
    await expect(page.getByRole("menuitem", { name: "在其他机器上继续…" })).toHaveCount(0);
    await page.keyboard.press("Escape");
    await snap(page, "continue-on-moved");

    // The one on work-mac: from where, the conversation as it was, and a turn there.
    await moved.getByRole("button", { name: "打开" }).click();
    const from = page.getByTestId("session-continued-from");
    await expect(from).toContainText("从 owner-mac 迁移而来", { timeout: 30_000 });
    const log = page.getByRole("log");
    await expect(log).toContainText("一");
    await expect(log).toContainText("二");
    const box = page.getByRole("textbox", { name: /^发给 / });
    await box.fill("say 在那边接着做");
    await box.press("Enter");
    await expect(log.getByText("在那边接着做", { exact: true })).toBeVisible({ timeout: 60_000 }); // its answer
    await snap(page, "continue-on-there");

    // Back to the first: archived, pointing here.
    await from.getByRole("button", { name: "打开原任务" }).click();
    await expect(page.getByTestId("session-continued-to")).toContainText("已在 work-mac 上继续");
  } finally {
    await app.close();
  }
});
