import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { createHash } from "node:crypto";
import { launch, sessionList, snap } from "./app";

// New Task (docs/technical-design.md §3.4): the owner starts a coding
// agent from the app, in a project or a GitHub repository, then goes on
// writing to it under the conversation. What the machine refuses stays in
// the sheet as it said it. An agent's session has no message box.

/** What the app menu sends the page (文件 › 新建任务…). */
async function command(app: ElectronApplication, page: Page, c: string) {
  await expect(await sessionList(page)).toBeVisible();
  type Main = { aideTest: { mainWindow(): { webContents: { send(channel: string, c: string): void } } } };
  await app.evaluate((_, c) => (globalThis as unknown as Main).aideTest.mainWindow().webContents.send("command", c), c);
}

test("starting a session in a project, then writing to it under the conversation", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 800 });
  // The + at the head of the task list.
  await (await sessionList(page)).waitFor();
  await page.locator(".side-h").getByRole("button", { name: "新建任务" }).click();
  const sheet = page.getByRole("dialog", { name: "新建任务" });
  await expect(sheet.getByRole("radiogroup", { name: "机器" }).getByRole("radio", { name: "owner-mac" })).toHaveAttribute("aria-checked", "true");
  await sheet.getByRole("radiogroup", { name: "Agent" }).getByRole("radio", { name: "Gemini CLI" }).click();
  await expect(sheet.getByRole("radiogroup", { name: "工作位置" }).getByRole("radio", { name: "项目" })).toHaveAttribute("aria-checked", "true");
  await expect(sheet.locator("button.picker[aria-label=\"项目\"]")).toHaveText("demo");
  // Gemini told this machine its models in an earlier session: they can be picked, the default unset, naming the one
  // its sessions run unless told (工单 #99).
  await expect(sheet.getByRole("button", { name: "模型", exact: true })).toHaveText("默认 · gemini-3-pro");
  await expect(sheet.getByRole("button", { name: "启动" })).toBeDisabled();
  await sheet.getByLabel("消息", { exact: true }).fill("say 从桌面发起");
  await snap(page, "newsession-sheet");
  await sheet.getByRole("button", { name: "启动" }).click();

  // The session opens, started by you, and runs.
  await expect(sheet).toBeHidden();
  await expect(page.getByRole("heading", { name: "say 从桌面发起" })).toBeVisible();
  await page.getByRole("button", { name: "会话设置" }).click();
  const card = page.getByRole("complementary", { name: "任务信息" });
  await expect(card.getByRole("listitem").first()).toHaveText(/你 发起$/);
  await page.keyboard.press("Escape");
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("从桌面发起");
  await expect(page.getByText("这一轮已完成。在下面再发一条消息即可在这个任务里继续。")).toBeVisible();

  // Written to from the box under it: ↩ sends.
  const box = page.getByLabel("发给 Gemini CLI 的消息");
  await box.fill("say 接着做");
  await box.press("Enter");
  await expect(log).toContainText("接着做");
  await expect(box).toHaveValue("");
  await snap(page, "newsession-composer");
  await app.close();
});

test("starting in a GitHub repository; what the machine refuses stays in the sheet", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 800 });
  await command(app, page, "newSession");
  const sheet = page.getByRole("dialog", { name: "新建任务" });
  await sheet.getByRole("radiogroup", { name: "Agent" }).getByRole("radio", { name: "Gemini CLI" }).click();
  await sheet.getByRole("radiogroup", { name: "工作位置" }).getByRole("radio", { name: "GitHub 仓库" }).click();
  await sheet.getByLabel("消息", { exact: true }).fill("say 在仓库里");
  const repo = sheet.getByLabel("仓库", { exact: true });
  const branch = sheet.getByLabel("分支", { exact: true });
  for (const [r, b, said] of [
    ["acme/private", "", "cannot reach GitHub repository acme/private"],
    ["acme/widget", "gone", "has no branch"],
  ]) {
    await repo.fill(r);
    await branch.fill(b);
    await sheet.getByRole("button", { name: "启动" }).click();
    await expect(sheet.getByRole("alert")).toContainText(said);
    await expect(sheet).toBeVisible();
  }
  await branch.fill("");
  await repo.fill("https://github.com/acme/widget");
  await sheet.getByRole("button", { name: "启动" }).click();
  await expect(sheet).toBeHidden();
  await page.getByRole("button", { name: "会话设置" }).click();
  const card = page.getByRole("complementary", { name: "任务信息" });
  await expect(card.getByRole("listitem")).toContainText(["GitHub 仓库 acme/widget，从 main 开始"]);
  await expect(page.getByRole("log", { name: "对话" })).toContainText("在仓库里");

  // An agent's session takes no messages from here.
  await (await sessionList(page)).getByText("来自 GitHub", { exact: true }).click();
  await expect(page.getByRole("heading", { name: "来自 GitHub" })).toBeVisible();
  await expect(page.getByLabel(/^发给 .* 的消息$/)).toHaveCount(0);
  await app.close();
});

test("starting with images and files: picked, seen, taken off, too many refused, said how the agent gets a picture, and read by the agent (工单 #240)", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 860 });
  await (await sessionList(page)).waitFor();
  await page.locator(".side-h").getByRole("button", { name: "新建任务" }).click();
  const sheet = page.getByRole("dialog", { name: "新建任务" });
  await sheet.getByRole("radiogroup", { name: "Agent" }).getByRole("radio", { name: "Gemini CLI" }).click();
  // The way in, with the limits said before anything is picked.
  await expect(sheet.getByRole("button", { name: "添加图片或文件" })).toBeVisible();
  await expect(sheet).toContainText("一条最多 20 个，合计不超过 32 MB");
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  const notes = Buffer.from("the secret is 4217\n");
  const pick = sheet.locator('input[data-attach="file"]');
  await pick.setInputFiles([{ name: "shot.png", mimeType: "image/png", buffer: png }, { name: "notes.txt", mimeType: "text/plain", buffer: notes }, { name: "junk.bin", mimeType: "application/octet-stream", buffer: Buffer.from("x") }]);
  const files = sheet.getByRole("list", { name: "已附上" });
  await expect(files.getByRole("listitem")).toHaveCount(3);
  await expect(files.getByRole("img", { name: "shot.png" })).toBeVisible();
  await expect(files.getByRole("listitem").filter({ hasText: "notes.txt" })).toContainText("文件 · 19 B");
  // This Gemini takes no images: said before it starts, not found out after.
  await expect(sheet.getByRole("note").filter({ hasText: "不能直接看图片" })).toBeVisible();
  await sheet.getByRole("button", { name: "移除 junk.bin" }).click();
  await expect(files.getByRole("listitem")).toHaveCount(2);
  // More than a message takes: refused by name, with the limit, at once.
  await pick.setInputFiles(Array.from({ length: 19 }, (_, i) => ({ name: `f${i}.txt`, mimeType: "text/plain", buffer: Buffer.from("x") })));
  await expect(files.getByRole("listitem")).toHaveCount(20);
  await expect(sheet.getByRole("alert")).toContainText("文件「f18.txt」没加上：一条消息最多带 20 个附件");
  for (let i = 0; i < 18; i++) await sheet.getByRole("button", { name: `移除 f${i}.txt` }).click();
  await expect(files.getByRole("listitem")).toHaveCount(2);
  await sheet.getByLabel("消息", { exact: true }).fill("files");
  await snap(page, "newsession-attach");
  await sheet.getByRole("button", { name: "启动" }).click();

  // The session opens with the files in its first message, and the agent read each, byte for byte.
  await expect(sheet).toBeHidden();
  const log = page.getByRole("log", { name: "对话" });
  const sha = (b: Buffer) => createHash("sha256").update(b).digest("hex").slice(0, 12);
  await expect(log).toContainText(`link notes.txt text/plain ${sha(notes)}`, { timeout: 30_000 });
  await expect(log).toContainText(`link shot.png image/png ${sha(png)}`);
  const sent = page.locator(".um").filter({ has: page.getByRole("list", { name: "随消息发送的附件" }) }).first();
  await expect(sent.getByRole("img", { name: "shot.png" })).toBeVisible({ timeout: 30_000 });
  await expect(sent.locator(".um-file").filter({ hasText: "notes.txt" })).toContainText("文件 · 19 B");
  await app.close();
});
