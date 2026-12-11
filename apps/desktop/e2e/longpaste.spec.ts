import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { createHash } from "node:crypto";
import { launch, sessionList, snap } from "./app";

// 工单 #182 第 4 条 (after upstream 96adf583): words of more than 5000 characters pasted at once into a box that takes
// files go as a text file, pasted-text.txt, its chip saying how many characters; up to 20000 they can be put back as
// words. 5000 stay words. The file goes with the message as any other (the scripted ACP agent reads it and says its
// SHA-256). The paste is a real one, from the computer's clipboard (so this spec runs on its own: clipboardSpecs).

const sha = (s: string) => createHash("sha256").update(Buffer.from(s)).digest("hex").slice(0, 12);

/** Starts a session of the owner's with Gemini CLI from 新建任务, and opens it. */
async function start(page: Page, prompt: string) {
  await (await sessionList(page)).waitFor();
  await page.locator(".side-h").getByRole("button", { name: "新建任务" }).click();
  const sheet = page.getByRole("dialog", { name: "新建任务" });
  await sheet.getByRole("radiogroup", { name: "Agent" }).getByRole("radio", { name: "Gemini CLI" }).click();
  await sheet.getByLabel("消息", { exact: true }).fill(prompt);
  await sheet.getByRole("button", { name: "启动" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.getByRole("heading", { name: prompt })).toBeVisible();
}

/** Pastes text from the clipboard into the focused box, as ⌘V / Ctrl+V does. */
async function paste(app: ElectronApplication, page: Page, text: string) {
  await app.evaluate(({ clipboard }, t) => clipboard.writeText(t), text);
  await page.keyboard.press("ControlOrMeta+V");
}

test("a long paste goes as pasted-text.txt, can be put back as words up to 20000 characters, and reaches the agent as a file", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 860 });
  await start(page, "say 长粘贴");
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("长粘贴");
  const composer = page.locator(".mbox form.composer");
  const box = composer.getByRole("textbox", { name: "发给 Gemini CLI 的消息" });
  const files = composer.getByRole("list", { name: "已附上" });

  // 5000 characters stay words.
  const five = "a".repeat(5000);
  await box.click();
  await paste(app, page, five);
  await expect(box).toHaveValue(five);
  await expect(files).toHaveCount(0);
  await box.fill("");

  // 5001 and more: a file, the box keeping what was written; its chip names it and says how many characters.
  const long = Array.from({ length: 120 }, (_, i) => `第 ${i + 1} 行：the quick brown fox jumps over the lazy dog`).join("\n");
  expect(long.length).toBeGreaterThan(5000);
  await box.fill("看这段：");
  await paste(app, page, long);
  await expect(box).toHaveValue("看这段：");
  const chip = files.getByRole("listitem").filter({ hasText: "pasted-text.txt" });
  await expect(chip).toHaveCount(1);
  await expect(chip).toContainText(`${long.length} 个字符`);
  await expect(chip.getByRole("button", { name: "转为文本" })).toBeVisible();
  await snap(page, "longpaste-chip");
  // The same words pasted again go once; other words are another file.
  await paste(app, page, long);
  await expect(files.getByRole("listitem")).toHaveCount(1);
  const other = "b".repeat(long.length);
  await paste(app, page, other);
  await expect(files.getByRole("listitem")).toHaveCount(2);
  await expect(files.getByRole("listitem").filter({ hasText: "pasted-text-2.txt" })).toContainText(`${other.length} 个字符`);

  // 转为文本: the file goes, its words come back at the end of the box on a line of their own, the box focused.
  await chip.getByRole("button", { name: "转为文本" }).click();
  await expect(files.getByRole("listitem")).toHaveCount(1);
  await expect(box).toHaveValue(`看这段：\n${long}`);
  await expect(box).toBeFocused();
  await composer.getByRole("button", { name: "移除 pasted-text-2.txt" }).click();
  await expect(files).toHaveCount(0);

  // More than 20000: a file that stays one, no 转为文本.
  const huge = "c".repeat(20001);
  await box.fill("");
  await paste(app, page, huge);
  const big = files.getByRole("listitem").filter({ hasText: "pasted-text.txt" });
  await expect(big).toContainText("20001 个字符");
  await expect(big.getByRole("button", { name: "转为文本" })).toHaveCount(0);
  await snap(page, "longpaste-huge");

  // Sent: the agent reads it as any file, byte for byte.
  await box.fill("files");
  await box.press("Enter");
  await expect(log).toContainText(`link pasted-text.txt text/plain ${sha(huge)}`, { timeout: 30_000 });
  await expect(files).toHaveCount(0);
  await expect(box).toHaveValue("");
  await app.close();
});
