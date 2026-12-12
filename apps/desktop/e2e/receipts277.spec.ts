import { expect, test } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 工单 #277 on the desktop: an agent's session whose turn ended with its work not done (it says its branch tasks still
// run, and it was started expecting a pull request its branch doesn't have). Its row says 「未做完」 in the caution's
// tint, not like a turn done; its page says why under the header, and what to do; its settings say where the turn's
// receipt went and that it got there.

test("a turn that ended with its work not done is told as such, and where its receipt went", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    const title = "点检工单 #18";
    const list = await sessionList(page);
    const row = list.getByRole("listitem").filter({ hasText: title });
    const chip = row.locator(".ufchip");
    await expect(chip).toHaveText("未做完", { timeout: 30_000 });
    await expect(chip).toHaveAttribute("title", /它自己说还没做完：采集端与主系统两个分支任务还在跑/);

    await row.click();
    await expect(page.getByRole("heading", { name: title }).first()).toBeVisible();
    const tip = page.locator(".uftip");
    await expect(tip.locator("b")).toHaveText("这一轮结束了，但活没干完");
    await expect(tip).toContainText("它自己说还没做完：采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。");
    await expect(tip).toContainText(/约定要开 PR，分支 \S+ 上没有/);
    await expect(tip).toContainText("要它接着做，就发一条消息。");
    await snap(page, "277-unfinished");

    await page.getByRole("button", { name: "会话设置" }).click();
    const card = page.getByRole("complementary", { name: "回执" });
    await expect(card).toContainText("已送达");
    await expect(card).toContainText("muse");
    await expect(card).toContainText("第 1 轮结束时的回执 · 未做完");
    await snap(page, "277-receipt");
  } finally {
    await app.close();
  }
});
