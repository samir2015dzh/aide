import { expect, test } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// Handing work out (工单 #41, docs/personas.md, as 批 G has it): there is no Hand Work To page beside the roster — a
// bot is picked in the roster and written to on its own page, with no contact made first. A contact is the bot's own
// name, avatar and presets, made on its page: the bot is then called by it in the roster, the first message starts a
// task with its project and agent, the next goes on in the same task. Deleting the contact keeps its task and gives
// the bot its own name back.
test("handing work to a detected agent from its page; a contact made there, written to twice, deleted", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 800 });
  const roster = page.getByRole("region", { name: "Bot" });
  await expect(roster.getByRole("button", { name: /派活/ })).toHaveCount(0);
  const here = roster.getByRole("group", { name: "owner-mac" });
  await here.getByRole("button", { name: /^Gemini CLI/ }).click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Gemini CLI/ });
  const convs = bot.getByRole("list", { name: "对话" });
  await bot.getByRole("textbox", { name: "给 Gemini CLI 发消息" }).fill("say 直接派活");
  await bot.getByRole("textbox", { name: "给 Gemini CLI 发消息" }).press("Enter");
  await expect(convs.getByRole("listitem").filter({ hasText: "say 直接派活" })).toBeVisible({ timeout: 30_000 });
  await snap(page, "personas-bot-page");

  // A contact, made on its settings page (工单 #65: a short button, no sentence in its place; #97: a page of their own):
  // a name, an avatar, its project.
  await bot.getByRole("button", { name: "设置", exact: true }).click();
  await page.getByRole("region", { name: "Gemini CLI 的设置" }).getByRole("region", { name: "名字和头像" }).getByRole("button", { name: "给它起名字、换头像" }).click();
  const form = page.getByRole("dialog", { name: "添加联系人" });
  await snap(page, "personas-add-contact");
  // 工单 #270 §7: 置顶到常用 a switch on a row of its own, never a native checkbox; the role prompt three lines high.
  await expect(form.locator("input[type=checkbox]")).toHaveCount(0);
  const pin = form.getByRole("switch", { name: "置顶到常用" });
  await expect(pin).toHaveAttribute("aria-checked", "false");
  await pin.click();
  await expect(pin).toHaveAttribute("aria-checked", "true");
  await pin.click();
  await expect(pin).toHaveAttribute("aria-checked", "false");
  expect((await form.getByLabel("角色设定提示词").boundingBox())!.height).toBeGreaterThan(60);
  await form.getByLabel("名字", { exact: true }).fill("前端助手");
  await form.getByRole("group", { name: "形状" }).getByRole("button", { name: "爱心" }).click();
  await expect(form.getByRole("radiogroup", { name: "机器" }).getByRole("radio", { name: "owner-mac" })).toHaveAttribute("aria-checked", "true");
  await expect(form.getByRole("radiogroup", { name: "Agent" }).getByRole("radio", { name: "Gemini CLI" })).toHaveAttribute("aria-checked", "true");
  await expect(form.getByRole("button", { name: "项目", exact: true })).toHaveText("demo");
  // Instructions longer than the server takes: said there, in plain words, and the form stays (工单 #309).
  await form.getByLabel("角色设定提示词").evaluate((el: HTMLTextAreaElement, text) => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(el, text);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  }, "逐行审查，给出理由。\n".repeat(150_000));
  await form.getByRole("button", { name: "保存" }).click();
  await expect(form).toContainText("内容太大，服务器（中继）不收：删短一些再试。", { timeout: 20_000 });
  await form.getByText("内容太大").scrollIntoViewIfNeeded();
  await snap(page, "309-too-large");
  await form.getByLabel("角色设定提示词").fill("");
  await form.getByRole("button", { name: "保存" }).click();

  // The bot is called by it now, in the roster and on its page; writing goes on in its current conversation (工单 #67).
  await expect(here.getByRole("button", { name: /^前端助手/ })).toBeVisible();
  await page.getByRole("button", { name: "返回 前端助手" }).click();
  const named = page.getByRole("region", { name: "前端助手", exact: true });
  const box = named.getByRole("textbox", { name: "给 前端助手 发消息" });
  const rows = named.getByRole("list", { name: "对话" }).getByRole("listitem");
  const count = await rows.count();
  await expect(named.locator(".bot-stream .conv-row.cur")).not.toContainText("进行中", { timeout: 60_000 });
  await box.fill("say 联系人第一句");
  await box.press("Enter");
  await expect(named.locator(".composer-state")).toContainText("已发到", { timeout: 30_000 });
  await expect(rows).toHaveCount(count);
  await named.locator(".bot-stream .conv-row.cur .conv-main").click();
  await expect(page.getByRole("log", { name: "对话" })).toContainText("联系人第一句", { timeout: 30_000 });

  // Its name changed alone (工单 #78): saving waits for a change, and a new name is one.
  await here.getByRole("button", { name: /^前端助手/ }).click();
  await page.getByRole("region", { name: "前端助手", exact: true }).getByRole("button", { name: "设置", exact: true }).click();
  await page.getByRole("region", { name: "前端助手 的设置" }).getByRole("region", { name: "名字和头像" }).getByRole("button", { name: "修改「前端助手」" }).click();
  const edit = page.getByRole("dialog", { name: "编辑联系人" });
  await expect(edit.getByRole("button", { name: "保存" })).toBeDisabled();
  await edit.getByLabel("名字", { exact: true }).fill("前端助手二号");
  await expect(edit.getByRole("button", { name: "保存" })).toBeEnabled();
  await edit.getByRole("button", { name: "保存" }).click();
  await expect(here.getByRole("button", { name: /^前端助手二号/ })).toBeVisible();

  // Deleted, from its pencil: the contact goes, the bot has its own name again, its conversation stays.
  await here.getByRole("button", { name: /^前端助手二号/ }).click();
  await page.getByRole("region", { name: "前端助手二号", exact: true }).getByRole("button", { name: "设置", exact: true }).click();
  await page.getByRole("region", { name: "前端助手二号 的设置" }).getByRole("region", { name: "名字和头像" }).getByRole("button", { name: "修改「前端助手二号」" }).click();
  await page.getByRole("dialog", { name: "编辑联系人" }).getByRole("button", { name: "删除联系人" }).click();
  // It asks first, in place (工单 #291 #13).
  await page.getByRole("dialog", { name: "编辑联系人" }).getByRole("group", { name: "删除「前端助手二号」？" }).getByRole("button", { name: "删除", exact: true }).click();
  await expect(here.getByRole("button", { name: /^Gemini CLI/ })).toBeVisible();
  const list = await sessionList(page);
  await expect(list.getByText("say 直接派活")).toBeVisible();
  await app.close();
});
