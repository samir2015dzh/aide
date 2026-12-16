import { expect, test } from "@playwright/test";
import { launch, snap } from "./app";
import { openFromSearch, sessionList } from "./sessions";

// 工单 #284: the owner's personal agent (Muse) stopped one of the owner's sessions, started in the app, and archived
// another, for the owner. Each session's record says so, with Muse's name and when: the owner sees their agent did
// it, not a session that went quiet by itself.
test("a session the owner's agent stopped or archived for them says so in its record", async () => {
  const { page } = await launch();

  await openFromSearch(page, "代停示例");
  const stopped = page.getByTestId("agent-control");
  await expect(stopped).toContainText("你的 Agent Muse 代你停下了这个会话。", { timeout: 30_000 });
  await expect(stopped).toContainText(/ · (刚刚|\d+ 分钟前)/);
  await expect(page.getByText(/Muse 打断了这一轮/)).toBeVisible();
  await snap(page, "agentcontrol-stopped");

  // The archived one, from the list's archived sessions.
  const list = await sessionList(page);
  await page.getByRole("button", { name: "显示已归档" }).click();
  await list.getByText("代归档示例", { exact: true }).click();
  await expect(page.getByText("已归档：只读，副本已释放，改动还在分支上。")).toBeVisible();
  const archived = page.getByTestId("agent-control");
  await expect(archived).toContainText("你的 Agent Muse 代你归档了这个会话。", { timeout: 30_000 });
  await snap(page, "agentcontrol-archived");
});
