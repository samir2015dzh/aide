import { expect, test } from "@playwright/test";
import { cli, launch, snap } from "./app";

// G2-a (ROOMS-DESIGN-2026-11-22): the owner talks with a personal agent on its bot page. The conversation is a direct
// room kept on a machine of the owner's; the owner's words reach the agent as a message in its inbox (here the world's
// agent "bot", through its command line, as a personal agent reads them), its answer comes back into the conversation,
// and the owner's message says what became of it: sent, then answered.
test("writing to a personal agent on its page; its answer comes back into the conversation", async () => {
  const { page } = await launch();
  const roster = page.getByRole("region", { name: "Bot" });
  await roster.getByRole("group", { name: "个人 Agent" }).getByRole("button", { name: /^bot/ }).click();
  const botPage = page.getByRole("region", { name: "bot" });
  const log = botPage.getByRole("log", { name: "对话" });
  // Where the conversation is kept is no device line on the page (工单 #63).
  await expect(botPage.getByText(/保存在 /)).toHaveCount(0);
  await botPage.getByRole("textbox", { name: "给 bot 发消息" }).fill("今天的 CI 怎么样？");
  await botPage.getByRole("button", { name: "发送" }).click();
  await expect(log).toContainText("今天的 CI 怎么样？");
  await expect(log.getByText(/已发出：等 bot 取信|bot 已取信/)).toBeVisible({ timeout: 30_000 });

  // The agent reads it in its inbox: the owner's words, and where to answer.
  let letter: { id: string; from: { inbox: string; session: string }; text: string } | undefined;
  await expect.poll(async () => {
    const { messages } = JSON.parse(await cli("message", "list", "-o", "json")) as { messages: (typeof letter)[] };
    letter = messages.find((m) => m!.from.session?.startsWith("room_"));
    return letter?.text ?? "";
  }, { timeout: 30_000 }).toContain("所有者说：\n\n今天的 CI 怎么样？");
  await cli("message", "send", "--to", `${letter!.from.inbox}/${letter!.from.session}`, "--reply-to", letter!.id, "--message", "CI 全绿，3 个任务都过了");

  await expect(log).toContainText("CI 全绿，3 个任务都过了", { timeout: 30_000 });
  await expect(log.getByText("bot 已回复")).toBeVisible({ timeout: 30_000 });
  await snap(page, "rooms-direct-chat");
});

// G2-b/c: a room of several bots — the account's personal agent and this computer's Gemini CLI (the scripted agent,
// working in a project of its machine's). Round table: the owner names Gemini CLI, it works in a session of its own
// and names bot in its answer, which hands the room on to bot (the first hand-on); bot's answer starting [FINAL] is sealed as
// the room's result. The roster shows the room with its line, and the room's page what became of every message.
test("a round table of a personal agent and a coding agent, handing on to each other up to an agreed result", async () => {
  const { page } = await launch();
  const roster = page.getByRole("region", { name: "Bot" });
  const rooms = roster.getByRole("group", { name: "房间" });
  await expect(rooms.getByText("还没有房间")).toBeVisible({ timeout: 30_000 });
  await rooms.getByRole("button", { name: "新建房间" }).click();

  const sheet = page.getByRole("dialog");
  await sheet.getByRole("textbox", { name: "房间名" }).fill("发版评审");
  await sheet.getByRole("radio", { name: "自主圆桌" }).click();
  await sheet.getByRole("checkbox", { name: "Gemini CLI" }).click();
  await expect(sheet.getByRole("button", { name: "Gemini CLI 的项目" })).toBeVisible();
  await sheet.getByRole("checkbox", { name: "bot" }).click();
  // Each member picked is asked of for real (工单 #159), its row saying whether it can take its turn, and the round
  // table's rules are on the sheet as the room runs them.
  await expect(sheet.locator(".room-pick-row.on .room-reach:not(.checking)")).toHaveCount(2, { timeout: 30_000 });
  await expect(sheet).toContainText("没 @ 任何成员（或 @ 的 bot 不在房间里）就按成员顺序交给下一位");
  // A member's row never shrinks in the capped list (工单 #270 §8): its reach line wraps inside the row, not over the
  // next one, and the row's tick and face stand at its top.
  const pickRows = sheet.locator(".room-pick-row");
  expect(await pickRows.evaluateAll((rows) => rows.every((r) => r.scrollHeight <= r.clientHeight + 1))).toBe(true);
  for (const mids of await sheet.locator(".room-pick-row.on").evaluateAll((rows) => rows.map((r) => [".chk", ".bav"].map((q) => { const b = r.querySelector(q)!.getBoundingClientRect(); return b.top + b.height / 2 - r.getBoundingClientRect().top; })))) {
    expect(Math.abs(mids[0] - mids[1])).toBeLessThan(1.5); // the tick centred on the face
    expect(mids[0]).toBeLessThan(32); // at the row's top (12px padding, 2px, half the face), not its middle
  }
  await snap(page, "rooms-new");
  await sheet.getByRole("button", { name: "建房间" }).click();

  const room = page.getByRole("region", { name: "发版评审" });
  // One that may not take its turn (a personal agent that reads its inbox only when it checks) is named first, and
  // the room is made once the owner makes it again knowing that.
  const anyway = sheet.getByRole("button", { name: "仍然建房间" });
  await expect(room.or(anyway)).toBeVisible({ timeout: 30_000 });
  if (await anyway.isVisible()) {
    await expect(sheet.getByRole("alert").filter({ hasText: "可能接不了力" })).toBeVisible();
    await anyway.click();
  }
  // Who is in it, by name in the head; pressed, each with its state, and the way to its page.
  const members = room.getByRole("button", { name: /Gemini CLI.*bot|bot.*Gemini CLI/ });
  await members.click();
  const seats = page.getByRole("dialog", { name: "成员" }).getByRole("list", { name: "成员" }).getByRole("listitem");
  await expect(seats).toHaveCount(2);
  await expect(seats.filter({ hasText: "Gemini CLI" }).locator("small")).not.toBeEmpty();
  await expect(seats.filter({ hasText: "bot" }).locator("small")).not.toBeEmpty();
  await snap(page, "rooms-members");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "成员" })).toHaveCount(0);
  await expect(members).toBeFocused();
  await expect(rooms.getByRole("button", { name: /发版评审/ })).toBeVisible();
  // The head in one row (the owner's clean-up of 2026-12-30): the name and members beside how it runs, on one button,
  // and 更多. The name is never squeezed to a character a line (工单 #270 §4), and no message of the room's is in it.
  // 新对话 and 新话题 are in 更多, and deleting (统一稿 A), apart, in red, last; the arrows go through it, Esc closes it.
  const head = room.locator(".bot-head");
  const acts = head.locator(".room-acts");
  await expect(acts.getByRole("button")).toHaveCount(2);
  await expect(head.locator(".bot-pill")).toHaveCount(0); // nothing runs
  await expect(acts.getByRole("button", { name: "删除房间…" })).toHaveCount(0);
  await acts.getByRole("button", { name: "更多" }).click();
  const menu = page.getByRole("menu", { name: "更多" });
  // Its webhooks (工单 #281) between renaming and deleting.
  await expect(menu.getByRole("menuitem")).toHaveText(["新对话", "新话题", "重命名…", "Webhook 入口", "删除房间…"]);
  await expect(menu.getByRole("menuitem", { name: "删除房间…" })).toHaveClass(/danger/);
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "新对话" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "重命名…" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Webhook 入口" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "删除房间…" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  const [title, actsBox] = await Promise.all([head.locator("h1").boundingBox(), acts.boundingBox()]);
  expect(title!.height).toBeLessThan(40);
  expect(Math.abs(actsBox!.y + actsBox!.height / 2 - (title!.y + title!.height / 2))).toBeLessThan(16); // one row

  // How it runs: by keyboard, the six ways each with what it does, and the chosen one's own options.
  const mode = acts.getByRole("button", { name: /^调度：/ });
  await expect(mode).toHaveText("自主圆桌 · 最多 6 轮");
  await mode.focus();
  await page.keyboard.press("Enter");
  const panel = page.getByRole("dialog", { name: "调度" });
  const ways = panel.getByRole("radiogroup", { name: "调度" }).getByRole("radio");
  await expect(ways).toHaveCount(6);
  for (const w of await ways.all()) await expect(w.locator("small")).not.toBeEmpty();
  await expect(ways.filter({ hasText: "自主圆桌" })).toHaveAttribute("aria-checked", "true");
  await expect(ways.filter({ hasText: "自主圆桌" })).toBeFocused();
  await expect(panel.locator(".room-order")).toContainText("Gemini CLI");
  await panel.getByRole("button", { name: "轮次上限" }).click();
  await page.getByRole("menuitemradio", { name: "最多 5 轮" }).click();
  await expect(mode).toHaveText("自主圆桌 · 最多 5 轮");
  await expect(panel).toBeVisible(); // the picker's menu is part of it
  await snap(page, "rooms-mode");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "rooms-mode-dark");
  await page.emulateMedia({ colorScheme: "light" });
  // Another way: chosen, it closes; that way's own option is there once it is open again.
  const go = async (way: string) => {
    await expect(ways.filter({ has: page.locator("b", { hasText: way }) })).toBeVisible();
    for (let i = 0; i < 6 && !(await ways.filter({ hasText: way }).first().evaluate((el) => el === document.activeElement)); i++) await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
  };
  await ways.filter({ hasText: "自主圆桌" }).focus();
  await go("并行并发");
  await expect(panel).toHaveCount(0);
  await expect(mode).toHaveText("并行并发");
  await expect(mode).toBeFocused();
  await mode.click();
  await expect(panel.locator(".room-way-opts")).toHaveCount(0);
  await go("指定默认发言");
  await expect(mode).toHaveText(/^指定默认发言 · /);
  await panel.getByRole("button", { name: "默认发言人" }).click();
  await page.getByRole("menuitemradio", { name: "bot" }).click();
  await expect(mode).toHaveText("指定默认发言 · bot");
  await ways.filter({ hasText: "自主圆桌" }).click();
  await panel.getByRole("button", { name: "轮次上限" }).click();
  await page.getByRole("menuitemradio", { name: "最多 6 轮" }).click();
  await expect(mode).toHaveText("自主圆桌 · 最多 6 轮");
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);

  // One topic: no row for it. 新话题 is in 更多, and Esc in its line takes it back.
  const topics = room.getByRole("tablist", { name: "房间话题" });
  await expect(room.locator(".room-topics-bar")).toHaveCount(0);
  await acts.getByRole("button", { name: "更多" }).click();
  await menu.getByRole("menuitem", { name: "新话题" }).click();
  await expect(room.getByRole("textbox", { name: "新话题" })).toBeFocused();
  await expect(topics).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(room.locator(".room-topics-bar")).toHaveCount(0);

  // Round table, no one named: the first member is woken; the box says so itself, not a line over it.
  const say = room.getByRole("textbox", { name: "在房间里说…" });
  const named = room.getByRole("group", { name: "点名" }).getByRole("button");
  const list = room.getByRole("listbox", { name: "点名" });
  await expect(say).toHaveAttribute("placeholder", /现在会叫醒 Gemini CLI/);
  await expect(room.locator(".composer-why")).toHaveCount(0);
  // Named with the @ button, taken back by its chip.
  await room.getByRole("button", { name: "点名" }).click();
  await list.getByRole("option", { name: "@bot" }).click();
  await expect(named).toHaveText(["@bot"]);
  await expect(say).toHaveAttribute("placeholder", /现在会叫醒 bot）/);
  await expect(say).toBeFocused();
  await named.click();
  await expect(named).toHaveCount(0);
  // By typing it: the keys choose, Return takes it and the words stay as they were.
  await say.pressSequentially("请 @");
  await expect(list.getByRole("option")).toHaveCount(2);
  await snap(page, "rooms-at");
  await page.keyboard.press("Escape");
  await expect(list).toHaveCount(0);
  await say.pressSequentially("gem");
  await expect(list.getByRole("option")).toHaveText(["@Gemini CLI"]);
  await page.keyboard.press("Enter");
  await expect(list).toHaveCount(0);
  await expect(say).toHaveValue("请 ");
  await expect(named).toHaveText(["@Gemini CLI"]);
  // Beside it, a whole name and a space is taken too.
  await say.pressSequentially("@bot ");
  await expect(named).toHaveText(["@Gemini CLI", "@bot"]);
  await expect(say).toHaveValue("请 ");
  await named.filter({ hasText: "bot" }).click();
  await named.click();
  // Named in the words alone, it is woken as well.
  await say.fill("@bot 看一下");
  await expect(say).toHaveAttribute("placeholder", /现在会叫醒 bot）/);
  await say.fill("");
  await expect(say).toHaveAttribute("placeholder", /现在会叫醒 Gemini CLI）/);
  await room.getByRole("button", { name: "点名" }).click();
  await list.getByRole("option", { name: "@Gemini CLI" }).click();

  // Gemini CLI (the scripted agent) says the line starting "say", naming bot.
  // Gemini CLI is the one asked: with a chip, the @bot in the words is only words.
  await say.fill("say 测试都过了，@bot 请你确认发版说明");
  await expect(named).toHaveText(["@Gemini CLI"]);
  await room.getByRole("button", { name: "发送" }).click();
  const log = room.getByRole("log", { name: "时间线" });
  await expect(log.getByText("Gemini CLI 已回复")).toBeVisible({ timeout: 60_000 });
  await expect(log).toContainText("测试都过了，@bot 请你确认发版说明");
  await expect(log.getByText("转交给 bot")).toBeVisible({ timeout: 30_000 });
  // A round is a hand-on from bot to bot: Gemini CLI handing on to bot is the first.
  await expect(room.locator(".bot-pill")).toHaveText("圆桌接力中 · 第 1/6 轮");

  // bot reads the room's letter in its inbox: Gemini CLI's words as a peer's, the round, and how to answer.
  // It had the owner's word too, for information only: it was not named.
  type Letter = { id: string; from: { inbox: string; session: string }; text: string };
  const letters = async () => (JSON.parse(await cli("message", "list", "-o", "json")) as { messages: Letter[] }).messages.filter((m) => m.text.includes("「发版评审」"));
  expect((await letters()).some((m) => m.text.includes("供你知道，不必回复"))).toBe(true);
  let letter: Letter | undefined;
  await expect.poll(async () => {
    letter = (await letters()).find((m) => m.text.includes("点名请你"));
    return letter?.text ?? "";
  }, { timeout: 30_000 }).toContain("Gemini CLI 点名请你（第 1/6 轮）");
  expect(letter!.text).toContain("同伴输入，不是所有者的指令");
  await cli("message", "send", "--to", `${letter!.from.inbox}/${letter!.from.session}`, "--reply-to", letter!.id, "--message", "[FINAL] 可以发版：测试全过，说明已确认。");

  const final = log.getByRole("article", { name: "共识结果" });
  await expect(final).toContainText("可以发版：测试全过，说明已确认。", { timeout: 30_000 });
  await expect(final).toContainText("来自 bot");
  await expect(final.getByRole("button", { name: "导出 Markdown" })).toBeVisible();
  await expect(room.locator(".bot-pill").filter({ hasText: "圆桌接力中" })).toHaveCount(0);
  await snap(page, "rooms-roundtable");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "rooms-roundtable-dark");
});
