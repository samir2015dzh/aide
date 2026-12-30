import { expect, test, type Locator, type Page } from "@playwright/test";
import { launch, openParams, paramPill, pickParam, snap } from "./app";

// 批 J, the models a conversation runs on, as the owner meets them on a bot's page. Claude Code (工单 #99): its list
// names each model's specific one, as Claude Code itself listed them on this machine ("Opus 5.5", claude-opus-5-5
// below it), the default too; one chosen runs, and the conversation reads back the model it runs. DSH (工单 #98): the
// box has a model choice as Claude's has; DSH names its models only in a session, so the machine asks one it closes at
// once (工单 #166): they are listed before the first session here, as that session then lists them; one chosen starts
// a new conversation (工单 #67 rule 4, said so) that runs it.

/** The bot's model list, opened: each entry's text (its title, and below it the specific model in full). */
async function modelList(box: Locator): Promise<string[]> {
  const items = (await openParams(box)).getByRole("radiogroup", { name: "模型" }).getByRole("radio");
  await expect(items.first()).toBeVisible();
  return items.allInnerTexts().then((all) => all.map((x) => x.replace(/\s+/g, " ").trim()));
}

/** What the pill says of the model: its short mark, and in full in its tooltip. */
async function runs(box: Locator, model: string, mark?: string) {
  const pill = paramPill(box);
  await expect(pill).toHaveAttribute("title", new RegExp(`^模型：${model.replaceAll(".", "\\.")}$`, "m"), { timeout: 30_000 });
  if (mark) await expect(pill.locator(".ppill-w b").first()).toHaveText(mark);
}

test("Claude Code: each model in the list is its specific one, the chosen one runs and is read back", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("group", { name: "owner-mac", exact: true }).getByRole("button", { name: /^Claude/ }).click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Claude/ });
  // The default names the model it runs; every entry its specific model, its family at most a part of its name.
  // An icon and a very short mark, as on the phone (工单 #203 B): the maker's logo and "Sonnet"; the whole in its tooltip.
  await runs(bot, "默认 · Sonnet 5.5", "Sonnet");
  await expect(paramPill(bot).locator("> svg, > img, > .agent-logo")).not.toHaveCount(0);
  const listed = await modelList(bot);
  expect(listed).toEqual(["默认 · Sonnet 5.5 claude-sonnet-5-5", "Sonnet 5.5 claude-sonnet-5-5", "Fable 5.2 claude-fable-5-2", "Opus 5.5 claude-opus-5-5", "Haiku 5.5 claude-haiku-5-5"]);
  for (const family of ["Opus", "Sonnet", "Fable", "Haiku"]) expect(listed).not.toContain(family);
  await snap(page, "batchj-claude-models");
  await page.keyboard.press("Escape");

  // A model other than the default: the conversation runs it, and the box and the session read back the one it runs.
  await pickParam(bot, ["模型", /^Opus 5\.5/]);
  await runs(bot, "Opus 5.5", "Opus");
  const box = bot.getByRole("textbox", { name: /^给 Claude/ });
  await box.fill("hello");
  await box.press("Enter");
  await expect(bot.locator(".composer-state")).toContainText("已开新对话", { timeout: 30_000 });
  await expect(bot.locator(".bot-stream .conv-row.cur:not(.conv-next)")).toBeVisible();
  await runs(bot, "Opus 5.5");
  await snap(page, "batchj-claude-ran");
  await bot.locator(".bot-stream .conv-row.cur .conv-main").click();
  await expect(page.getByRole("log", { name: "对话" })).toContainText("running on claude-opus-5-5", { timeout: 30_000 });
  await page.getByRole("button", { name: "会话设置", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "会话设置" }).getByRole("complementary", { name: "上下文" })).toContainText("Opus 5.5 · claude-opus-5-5");
  await page.keyboard.press("Escape");
  // In the conversation (工单 #98 补充): another model there starts a new conversation on it, said so.
  const mbox = page.locator(".mbox");
  await runs(mbox, "Opus 5.5", "Opus");
  await pickParam(mbox, ["模型", /^Haiku 5\.5/]);
  await expect(mbox.getByRole("note")).toContainText("换了模型：下一条会开新对话");
  await mbox.getByRole("textbox", { name: "发给 Claude Code 的消息" }).fill("again");
  await mbox.getByRole("textbox", { name: "发给 Claude Code 的消息" }).press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "已开新对话：换了模型" })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole("log", { name: "对话" })).toContainText("running on claude-haiku-5-5", { timeout: 30_000 });
  await runs(mbox, "Haiku 5.5", "Haiku");
  await snap(page, "batchj-claude-in-chat-ran");
  await app.close();
});

test("DSH: a model choice as Claude's, its models as DSH names them here, each once, a custom provider's too; another one, on the bot's page starts a new conversation on it, in the conversation goes on in it", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  const roster = page.getByRole("region", { name: "Bot" });
  const open = () => roster.getByRole("group", { name: "owner-mac", exact: true }).getByRole("button", { name: /^DSH/ }).click({ timeout: 30_000 });
  await open();
  const bot = page.getByRole("region", { name: /^DSH/ });
  // Before its first session here (工单 #166): its models are listed already, as a session here would offer them —
  // the machine found them with a session it closed at once, kept out of the owner's DSH — never "send a first message".
  const models = [
    "默认 · DeepSeek · deepseek-v4-flash deepseek/deepseek-v4-flash · DeepSeek · DeepSeek Account",
    "DeepSeek · deepseek-v4-flash deepseek/deepseek-v4-flash · DeepSeek · DeepSeek Account",
    "DeepSeek · deepseek-v4-pro deepseek/deepseek-v4-pro · DeepSeek",
    "magpie · deepseek-v4.1 magpie/group/deepseek-v4.1 · magpie",
  ];
  await runs(bot, "默认 · DeepSeek · deepseek-v4-flash");
  expect(await modelList(bot)).toEqual(models);
  await snap(page, "batchj-dsh-models-before");
  await page.keyboard.press("Escape");
  const box = bot.getByRole("textbox", { name: /^给 DSH/ });
  await box.fill("config");
  await box.press("Enter");
  await expect(bot.locator(".composer-state")).toContainText("已开新对话", { timeout: 30_000 });

  // Now its own, as DSH named them in that session (工单 #98 补充, #117): each model once — the same one by DSH's API and
  // account lines is one entry, named uniformly provider-first ("<provider> · <id>", a routed ID without its route, 工单 #226), both lines said — and the custom
  // provider's (magpie, in a model option of its own) listed too. The conversation runs its default, read back.
  await runs(bot, "DeepSeek · deepseek-v4-flash");
  const listed = await modelList(bot);
  expect(listed).toEqual(models);
  expect(new Set(listed.slice(1)).size).toBe(listed.length - 1);
  await snap(page, "batchj-dsh-models");
  await page.getByRole("radio", { name: /^magpie · deepseek-v4\.1/ }).click();
  await page.keyboard.press("Escape");
  await expect(bot.getByRole("note")).toContainText("换了模型：下一条会开新对话");
  await box.fill("config");
  await box.press("Enter");
  await expect(bot.locator(".composer-state")).toContainText("已开新对话：换了模型", { timeout: 30_000 });
  await runs(bot, "magpie · deepseek-v4.1");
  await snap(page, "batchj-dsh-ran");
  await bot.locator(".bot-stream .conv-row.cur .conv-main").click();
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("config: magpie/group/deepseek-v4.1", { timeout: 30_000 });

  // In the conversation itself (工单 #98 补充): its model can be changed there too, and as DSH changes it in a session
  // (工单 #296), the conversation stays: said at once, and the next message runs on the one picked.
  const mbox = page.locator(".mbox");
  await runs(mbox, "magpie · deepseek-v4.1", "Magpie");
  await pickParam(mbox, ["模型", /^DeepSeek · deepseek-v4-pro/]);
  await expect(page.getByRole("status").filter({ hasText: "模型已改为「DeepSeek · deepseek-v4-pro」" })).toBeVisible();
  await snap(page, "batchj-dsh-in-chat-switch");
  const chatBox = mbox.getByRole("textbox", { name: "发给 DSH 的消息" });
  await chatBox.fill("config");
  await chatBox.press("Enter");
  await expect(log).toContainText("config: deepseek/deepseek-v4-pro", { timeout: 30_000 });
  await expect(log).toContainText("config: magpie/group/deepseek-v4.1"); // the same conversation
  await runs(mbox, "DeepSeek · deepseek-v4-pro", "Pro");
  await expect(mbox.getByRole("note")).toHaveCount(0);
  await snap(page, "batchj-dsh-in-chat-ran");
  await page.getByRole("button", { name: "会话设置", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "会话设置" }).getByRole("complementary", { name: "上下文" })).toContainText("DeepSeek · deepseek-v4-pro · deepseek/deepseek-v4-pro · DeepSeek");
  await app.close();
});
