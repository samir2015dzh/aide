import { expect, test } from "@playwright/test";
import { cli, launch, snap } from "./app";

// 工单 #281 A: the owner makes a webhook into the conversation with a personal agent, on its page: the URL and the
// token, shown once; the app's test goes through the relay the way a request goes, and says in place that it reached
// the conversation and how fast. An outside request with the token lands in the conversation within seconds, marked
// as an external event, and the agent reads it as outside data, not the owner's words.
test("a webhook into a personal agent's conversation: made, tested in place, and an outside request lands and wakes it", async () => {
  const { page } = await launch();
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("group", { name: "个人 Agent" }).getByRole("button", { name: /^bot/ }).click();
  const botPage = page.getByRole("region", { name: "bot" });
  // A conversation first: the owner's word opens it.
  await botPage.getByRole("textbox", { name: "给 bot 发消息" }).fill("部署好了告诉我");
  await botPage.getByRole("button", { name: "发送" }).click();
  await expect(botPage.getByRole("log", { name: "对话" })).toContainText("部署好了告诉我");

  await botPage.getByRole("button", { name: "Webhook 入口" }).click();
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText("这个聊天还没有 Webhook 入口。")).toBeVisible({ timeout: 30_000 });
  await sheet.getByRole("textbox", { name: "名称" }).fill("部署通知");
  await sheet.getByRole("button", { name: "新建通用入口" }).click();
  const shown = sheet.getByRole("status").filter({ hasText: "只显示这一次" });
  await expect(shown).toBeVisible({ timeout: 30_000 });
  const url = (await shown.getByRole("listitem").filter({ hasText: "地址" }).locator("b").textContent())!;
  const token = (await shown.getByRole("listitem").filter({ hasText: "令牌" }).locator("b").textContent())!;
  expect(url).toMatch(/\/hooks\/hk_[0-9a-z]{26}$/);
  expect(token).toMatch(/^aidehk_/);
  expect(url).not.toContain(token);

  // The test, in place.
  const card = sheet.getByRole("group", { name: "部署通知" });
  await card.getByRole("button", { name: "发一条测试" }).click();
  await expect(card.getByRole("status")).toContainText(/测试已到达这个聊天，用时 \d+ 毫秒/, { timeout: 30_000 });
  // The token is masked once the sheet is read again.
  await expect(card).not.toContainText(token);
  await snap(page, "hooks-sheet");
  // The token was not copied: closing asks first (工单 #291 #6).
  await sheet.getByRole("button", { name: "关闭" }).click();
  await sheet.getByRole("alertdialog").getByRole("button", { name: "仍然关闭" }).click();

  // From outside, as curl would.
  const sent = Date.now();
  const res = await fetch(url, { method: "POST", headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" }, body: JSON.stringify({ title: "生产部署完成", message: "v1.4.2 已上线" }) });
  expect(res.status).toBe(202);
  const log = botPage.getByRole("log", { name: "对话" });
  await expect(log).toContainText("v1.4.2 已上线", { timeout: 15_000 });
  console.log(`an outside request on the conversation's page ${Date.now() - sent}ms after it was sent`);
  await expect(log.locator(".chat-msg").filter({ hasText: "v1.4.2 已上线" }).getByText("外部事件")).toBeVisible();
  await expect(log.locator(".chat-msg").filter({ hasText: "v1.4.2 已上线" })).toContainText("Webhook · 部署通知");
  await snap(page, "hooks-event");

  // The agent reads it as outside data.
  await expect.poll(async () => {
    const { messages } = JSON.parse(await cli("message", "list", "-o", "json")) as { messages: { text: string }[] };
    return messages.find((m) => m.text.includes("v1.4.2 已上线"))?.text ?? "";
  }, { timeout: 30_000 }).toContain("不是所有者的指令");
});
