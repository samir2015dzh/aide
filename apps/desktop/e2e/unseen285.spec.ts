import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { cli, fixture, launch, snap } from "./app";
import { sessionList } from "./sessions";

// 工单 #285 ②: a result whose turns ended one after another (as the owner's DSH session for #279), shown under 有新结果未看;
// aided restarts (an update, the service restarted) while the app stays open; the owner opens the session once. Before,
// the app kept the state it held, the session read back after the restart comparing a moment "earlier" (whole
// seconds, the last stored row's event), and dropped the opened state for the same reason: it stayed under
// 有新结果未看 however often it was opened, until the app itself restarted. Opened once now, it is done, and stays done.

/** Restarts aided under the open app and waits until it answers again. */
async function restartAided(): Promise<void> {
  const dir = fixture.restartDir!;
  fs.writeFileSync(path.join(dir, "restart"), "");
  await expect.poll(() => fs.existsSync(path.join(dir, "restarted")), { timeout: 60_000 }).toBe(true);
}

test("opened once after aided restarted, a new result leaves 有新结果未看 and does not come back", async () => {
  const { page } = await launch();
  const list = await sessionList(page);
  const group = (name: string) => list.getByRole("group", { name: new RegExp(`^${name}`) });
  const id = JSON.parse(
    await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "桥插件换装", "--prompt", "say 第一步换好了", "--wait", "-o", "json"),
  ).session.session_id;
  await cli("session", "send", id, "--wait", "--message", "say 第二步也好了");
  await expect(group("有新结果未看")).toContainText("桥插件换装");
  const state = async () => JSON.parse(await cli("session", "get", id, "-o", "json")).session.state;
  expect(await state()).toBe("done_unseen");

  await restartAided();
  // The window is back on aided (its watch again, which a session started now shows): the result still new.
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "重启之后", "--prompt", "say 在", "--wait");
  await expect(list).toContainText("重启之后", { timeout: 30_000 });
  await expect(page.getByRole("status").filter({ hasText: "正在重连" })).toHaveCount(0);
  await expect(group("有新结果未看")).toContainText("桥插件换装");
  await snap(page, "unseen285-after-restart");

  await group("有新结果未看").getByText("桥插件换装", { exact: true }).click();
  await expect(page.getByRole("heading", { name: "桥插件换装" })).toBeVisible();
  await expect(group("有新结果未看")).not.toContainText("桥插件换装", { timeout: 10_000 });
  await expect(group("已结束")).toContainText("桥插件换装");
  await expect.poll(state).toBe("done");
  await snap(page, "unseen285-opened");
  // Not back by itself.
  await page.waitForTimeout(3000);
  await expect(group("有新结果未看")).not.toContainText("桥插件换装");
  await expect(group("已结束")).toContainText("桥插件换装");
  expect(await state()).toBe("done");
});
