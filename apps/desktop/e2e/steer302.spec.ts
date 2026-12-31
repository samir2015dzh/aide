import { expect, test, type Page } from "@playwright/test";
import { launch, pick, sessionList, snap } from "./app";

// 工单 #302: while a turn runs, the owner picks where a message goes: 插话 (into this turn), 排队 (the next one), and
// apart from both, 打断. The conversation says of each what became of it, an agent that takes nothing mid-turn has
// 插话 greyed with why, and a 插话 the agent refuses waits for the next turn, said so. The scripted fake agent stands
// in for Claude Code, fakeacp for Gemini.

/** A Local API call from the app's page, as its own screens make them. */
async function call(page: Page, method: string, body: object): Promise<Record<string, unknown>> {
  return page.evaluate(
    async ({ method, body }) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })).json(),
    { method, body },
  );
}

/** Starts a session of the owner's own, from the app, and opens it; it says 开工了 once its turn runs. */
async function open(page: Page, agent: string, title: string, prompt: string) {
  const st = await call(page, "GetStatus", {});
  await call(page, "StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent, projectId: "demo", title, prompt } });
  await (await sessionList(page)).getByRole("listitem").filter({ hasText: title }).click();
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  await expect(page.locator(".dmain")).toContainText("开工了", { timeout: 30_000 });
}

const write = async (page: Page, text: string, button: string) => {
  await page.locator(".mbox textarea").fill(text);
  await page.locator(".mbox").getByRole("button", { name: button, exact: true }).click();
};

test("插话 goes into the running turn, 排队 waits in sight for the next, 打断 stands apart", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await open(page, "claude", "改首页配色", "say 开工了\\n先看现有的样式\nsleep 15s\nsay 配色改好了");
    const ways = page.getByRole("button", { name: "这条消息怎么送" });
    const menu = page.getByRole("menu", { name: "这条消息怎么送" });
    const steer = menu.getByRole("menuitemradio", { name: /^插话/ });
    const queue = menu.getByRole("menuitemradio", { name: /^排队/ });

    // Steering is what a message does where the agent takes it, as before there was a choice.
    await expect(ways).toHaveText("插话");
    await expect(page.getByRole("button", { name: /^打断/ })).toBeVisible();
    await page.locator(".mbox textarea").fill("say 收到，按钮用深蓝");
    await snap(page, "302-1-steer");

    // The other one is in the menu of the word beside the send button, each said in a sentence.
    await ways.click();
    await expect(steer).toBeChecked();
    await expect(steer).toContainText("插进正在跑的这一轮，Claude Code 走到下一步就会看到");
    await expect(queue).toContainText("等这一轮跑完，作为下一轮发出");
    await snap(page, "302-1-ways");
    await queue.click();
    await expect(ways).toHaveText("排队");
    await write(page, "say 移动端也改好了", "排队发送");
    const waiting = page.getByTestId("queued-list");
    await expect(waiting).toContainText("say 移动端也改好了");
    await expect(waiting).toContainText("排队中 · 下一轮发出");
    await expect(page.getByTestId("outbox-list")).toHaveCount(0); // once, not as the device's own too
    await expect(ways).toHaveText("排队"); // the choice holds for the turn
    await snap(page, "302-2-queue");

    // Steered past the one waiting, which goes on waiting.
    await ways.click();
    await steer.click();
    await write(page, "say 收到，按钮用深蓝", "插话发送");
    const sent = page.locator(".um", { hasText: "say 收到，按钮用深蓝" });
    await expect(sent.locator(".um-way")).toHaveText("插话");
    await expect(waiting).toContainText("say 移动端也改好了");
    await expect(waiting).not.toContainText("深蓝");
    await snap(page, "302-3-steered");

    // The turn ends with what was steered; the queued one is the next (the first prompt has the agent's words in it: the last ones count).
    const after = page.locator(".um", { hasText: "say 移动端也改好了" });
    await expect(after.locator(".um-way")).toHaveText("排队后发出", { timeout: 40_000 });
    await expect(waiting).toHaveCount(0);
    await expect(ways).toHaveCount(0, { timeout: 30_000 }); // idle: nothing to choose
    await expect(page.locator(".mbox").getByRole("button", { name: "发送", exact: true })).toBeVisible();
    const words = await page.locator(".dmain").innerText();
    const at = ["say 收到，按钮用深蓝", "配色改好了", "say 移动端也改好了"].map((w) => words.lastIndexOf(w));
    expect(at.every((x, i) => x >= 0 && (i === 0 || x > at[i - 1]))).toBe(true);
    await snap(page, "302-4-done");
  } finally {
    await app.close();
  }
});

test("a 插话 the turn does not take waits for the next one and says so", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await open(page, "claude", "代码审查", "refuse-steer\nsay 开工了\nsleep 15s\nsay 审完了");
    await write(page, "say 顺带看测试", "插话发送");
    await expect(page.getByTestId("queued-list")).toContainText("没能插进这一轮，已改为排队 · 下一轮发出");
    await snap(page, "302-5-steer-failed");

    // The bot's own page writes to the same conversation: the same choice, and what became of the message under the box.
    await page.locator("aside.side").getByRole("button", { name: /^Claude Code/ }).first().click();
    const bot = page.getByRole("region", { name: /^Claude Code/ });
    const ways = bot.getByRole("button", { name: "这条消息怎么送" });
    await expect(ways).toHaveText("插话");
    await pick(ways, /^排队/);
    await bot.locator("textarea").fill("say 再看文档");
    await bot.getByRole("button", { name: "排队发送", exact: true }).click();
    await expect(bot.locator(".composer-state")).toHaveText("已排队，「代码审查」这一轮跑完就发出");
    await snap(page, "302-7-bot-page");
    await (await sessionList(page)).getByRole("listitem").filter({ hasText: "代码审查" }).click();
    await expect(page.locator(".um", { hasText: "say 顺带看测试" }).locator(".um-way")).toHaveText("没能插进上一轮，改在这一轮发出", { timeout: 40_000 });
    await expect(page.locator(".am", { hasText: "顺带看测试" })).toBeVisible();
  } finally {
    await app.close();
  }
});

test("an agent that takes nothing mid-turn has 插话 greyed with why, and the message waits", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await open(page, "gemini", "整理文档", "say 开工了\nsleep 10s\nsay 整理完了");
    const ways = page.getByRole("button", { name: "这条消息怎么送" });
    const menu = page.getByRole("menu", { name: "这条消息怎么送" });
    await expect(ways).toHaveText("排队");
    await ways.click();
    await expect(menu.getByRole("menuitemradio", { name: /^插话/ })).toBeDisabled();
    await expect(menu.getByRole("menuitemradio", { name: /^插话/ })).toHaveText(/不能在一轮中途收消息，这条会排到下一轮$/);
    await expect(menu.getByRole("menuitemradio", { name: /^排队/ })).toBeChecked();
    await page.keyboard.press("Escape");
    await write(page, "say 目录也更新", "排队发送");
    await expect(page.getByTestId("queued-list")).toContainText("排队中 · 下一轮发出");
    await snap(page, "302-6-cannot-steer");
    await expect(page.locator(".um", { hasText: "say 目录也更新" }).locator(".um-way")).toHaveText("排队后发出", { timeout: 40_000 });
  } finally {
    await app.close();
  }
});
