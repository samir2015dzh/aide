import { expect, test } from "@playwright/test";
import { cli, launch, sessionList } from "./app";

// 工单 #242: the coordinator's one-off sessions pile up done and not opened. On 全部任务, 全部已读 clears them in
// one click and 归档已完成 leaves only what works and what needs a look, said with an undo, the archive found again
// among the archived. (The task feed had the same two until it went, 工单 #270.) The fixture's agent (bot) started every
// session: three ask or failed, one runs, one is done (opened); three more finish here, not opened.

test("全部已读 and 归档已完成 on 全部任务: one click each, nothing at work or waiting taken", async () => {
  for (const title of ["润色一", "润色二", "取文件"]) {
    await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", title, "--prompt", "say 好了", "--wait");
  }
  // Stopped by hand: 未完成 lists it, so it is not taken until the owner puts it away there (所有者 2026-12-22).
  const stopped = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "停下的", "--prompt", "sleep 60s", "-o", "json")).session.session_id;
  await cli("session", "interrupt", stopped);
  const { app, page } = await launch();
  const list = await sessionList(page);
  const bulk = page.locator(".tasks-col").getByRole("group", { name: "批量处置" });
  const row = (title: string) => list.getByRole("listitem").filter({ hasText: title });

  // One click from seeing the count to none unread.
  await bulk.getByRole("button", { name: "全部已读 3" }).click({ timeout: 30_000 });
  await expect(page.getByText("已将 3 个完成未看的会话标为已读")).toBeVisible();
  await expect(bulk.getByRole("button", { name: /^全部已读/ })).toHaveCount(0); // nothing left to do: gone

  // What finished goes; what asks, failed or runs stays.
  await bulk.getByRole("button", { name: "归档已完成 4" }).click();
  await expect(page.getByText(/^已归档 4 个已完成的会话/)).toBeVisible();
  for (const gone of ["润色一", "润色二", "取文件", "写 hello"]) await expect(row(gone)).toHaveCount(0);
  for (const kept of ["崩溃", "跑很久", "选颜色", "限流", "停下的"]) await expect(row(kept)).toHaveCount(1);

  // The line undoes it.
  await page.getByRole("button", { name: "撤销" }).click();
  await expect(row("润色一")).toHaveCount(1);

  // Archived again, and found among the archived.
  await bulk.getByRole("button", { name: "归档已完成 4" }).click();
  await expect(row("润色一")).toHaveCount(0);
  await page.getByRole("button", { name: "显示已归档" }).click();
  await expect(row("润色一")).toHaveCount(1);
  await expect(row("写 hello")).toHaveCount(1);
  await app.close();
});
