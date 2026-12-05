import { expect, test } from "@playwright/test";
import { cli, launch, navTo, sessionList } from "./app";

// 工单 #242: the coordinator's one-off sessions pile up done and not opened. On 任务动态, 全部标为已读 clears them in
// one click — the count goes there and then — and 归档全部已完成 leaves only what works and what needs a look, said
// with an undo, the archive found again on 全部任务. The fixture's agent (bot) started every session: three ask or
// failed, one runs, one is done (opened); three more finish here, not opened.

test("全部标为已读 and 归档全部已完成 on the task feed: one click each, nothing at work or waiting taken", async () => {
  for (const title of ["润色一", "润色二", "取文件"]) {
    await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", title, "--prompt", "say 好了", "--wait");
  }
  const { app, page } = await launch();
  await navTo(page, /^任务动态/);
  const view = page.getByRole("region", { name: "任务动态" });
  const rows = view.getByRole("list", { name: "派出的活" }).getByRole("listitem");
  const summary = view.getByTestId("tasks-summary");
  await expect(summary).toHaveText("3 个要看一眼 · 1 个在干活 · 3 个完成未看 · 1 个已完成");

  // One click from seeing the count to none unread.
  await view.getByRole("button", { name: "全部标为已读（3）" }).click();
  await expect(summary).toHaveText("3 个要看一眼 · 1 个在干活 · 4 个已完成");
  await expect(page.getByText("已将 3 个完成未看的会话标为已读")).toBeVisible();
  await expect(view.getByRole("button", { name: /^全部标为已读/ })).toBeDisabled();
  await expect(rows).toHaveCount(8);

  // What finished goes; what asks, failed or runs stays.
  await view.getByRole("button", { name: "归档全部已完成（4）" }).click();
  await expect(summary).toHaveText("3 个要看一眼 · 1 个在干活");
  await expect(rows).toHaveCount(4);
  const left = await rows.evaluateAll((els) => els.map((e) => e.getAttribute("aria-label")).sort());
  expect(left).toEqual(["崩溃", "跑很久", "选颜色", "限流"].sort());
  await expect(page.getByText(/^已归档 4 个已完成的会话/)).toBeVisible();

  // The line undoes it.
  await page.getByRole("button", { name: "撤销" }).click();
  await expect(rows).toHaveCount(8);

  // Archived again, and found on 全部任务 among the archived.
  await view.getByRole("button", { name: "归档全部已完成（4）" }).click();
  await expect(rows).toHaveCount(4);
  const list = await sessionList(page);
  await expect(list.getByRole("listitem").filter({ hasText: "润色一" })).toHaveCount(0);
  await page.getByRole("button", { name: "显示已归档" }).click();
  await expect(list.getByRole("listitem").filter({ hasText: "润色一" })).toHaveCount(1);
  await expect(list.getByRole("listitem").filter({ hasText: "写 hello" })).toHaveCount(1);
  await app.close();
});
