import { expect, test } from "@playwright/test";
import { launch, snap } from "./app";

// The Antigravity app's own conversations (工单 #184, docs/antigravity-sessions.md), on Antigravity's bot page: read
// from the app's own files on the machine, listed by their title in the app, opened read only there. One only in the
// app's plain log is read from that; one an older version keeps encrypted is listed, saying it can't be read yet, its
// content not shown. From one, Antigravity's own Remote Control opens (工单 #186).

test("the Antigravity app's conversations: listed by title, opened read only, the unreadable said so", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Antigravity/ });
  await bot.getByRole("button", { name: /全部对话/ }).click();
  const list = bot.getByRole("region", { name: "它自己的会话" });
  await expect(list).toContainText("Antigravity 应用在这台机器上的对话", { timeout: 30_000 });
  const row = list.getByRole("button", { name: /改登录页/ });
  await expect(row).toBeVisible({ timeout: 30_000 });
  await expect(row).toContainText("2 条消息");
  await expect(row).toContainText("site");
  await expect(row).toContainText("1 小时前"); // its last message (2 h ago, plus a minute)'s time, not its file's
  // Newest activity first: the one in the app's database, then the plain log's (a day earlier).
  await expect(list.getByRole("listitem").first()).toContainText("改登录页");
  await expect(list.getByRole("button", { name: /写个周报/ })).toContainText("2 条消息");
  const sealed = list.getByRole("button", { name: /8c3f0c3e/ });
  await expect(sealed).toContainText("这个版本的格式还读不了");
  await snap(page, "184-list");

  await row.click();
  const opened = page.locator(".own-session");
  await expect(opened.locator(".dsh-msg.user").filter({ hasText: "登录按钮太小了" })).toBeVisible();
  await expect(opened.getByText("已经放大到 44px。")).toBeVisible();
  // Read only, as every read-only page says it (统一稿 B): 只读 in the context strip and the line at its foot, why on hover.
  await expect(opened.locator(".ctx-strip")).toContainText("只读");
  const foot = opened.getByRole("note").filter({ hasText: "只读：在电脑上的 Antigravity 里继续" });
  await expect(foot).toHaveAttribute("title", /没法在 Aide 里直接接着聊/);
  // The way to go on is beside it; over the first message there is one line, its ledger, the card opening from it.
  await expect(foot.getByRole("button", { name: "在 Antigravity 远程控制里打开" })).toBeVisible();
  const card = opened.getByTestId("agy-session-stats");
  await expect(opened.locator(".agy-stats-line")).toContainText(/缓存命中率 [\d.]+% · 参考挂牌成本 \$/);
  await expect(card).toBeHidden();
  const first = (await opened.locator(".dsh-msg.user").first().boundingBox())!;
  expect(first.y).toBeLessThan(330);
  await expect(opened.locator(".shead-line")).toHaveText(/^已结束 · .*2 条消息 · site$/);
  await snap(page, "184-open");

  await opened.locator(".agy-stats-line summary").first().click();
  await expect(card).toBeInViewport();
  await expect(card).toContainText("未命中输入");
  await snap(page, "184-open-ledger");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "184-open-ledger-dark");
  await page.emulateMedia({ colorScheme: "light" });

  // 工单 #241: it opens at its end; read above, the way back shows, and one click takes it back down. A short window
  // makes this short conversation, its ledger open, longer than what is in sight.
  await page.setViewportSize({ width: 900, height: 340 });
  const scroll = opened.locator(".dsh-scroll");
  const below = () => scroll.evaluate((el) => Math.round(el.scrollHeight - el.scrollTop - el.clientHeight));
  await expect.poll(() => scroll.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeGreaterThan(300);
  await scroll.evaluate((el) => (el.scrollTop = el.scrollHeight));
  await expect.poll(below).toBeLessThan(80);
  await expect(opened.locator(".tobottom.on")).toHaveCount(0);
  const box = (await scroll.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + 20);
  for (let i = 0; i < 6; i++) await page.mouse.wheel(0, -200);
  await expect(opened.locator(".tobottom.on")).toBeVisible();
  await expect(opened.locator(".tobottom.on")).toHaveText(/回到底部/);
  await snap(page, "241-agy-away");
  await opened.locator(".tobottom.on").click();
  await expect.poll(below).toBeLessThan(80);
  await expect(opened.locator(".tobottom.on")).toHaveCount(0);
  await page.setViewportSize({ width: 1440, height: 900 });

  // 工单 #186: going on with it in Antigravity's own Remote Control — its dashboard first; the machine's address
  // pasted once, then straight into this conversation. Aide only opens the browser.
  await app.evaluate(({ shell }) => {
    (globalThis as unknown as { opened: string[] }).opened = [];
    shell.openExternal = async (u: string) => void (globalThis as unknown as { opened: string[] }).opened.push(u);
  });
  const opens = () => app.evaluate(() => (globalThis as unknown as { opened: string[] }).opened);
  const rc = opened.getByRole("region", { name: "在 Antigravity 远程控制里接着聊" });
  // How it works, asked for: 怎么用….
  await expect(rc.getByText("Enable Remote Control")).toBeHidden();
  await rc.getByText("怎么用…").click();
  await expect(rc.getByText("Enable Remote Control")).toBeVisible();
  await rc.getByText("怎么用…").click();
  await rc.getByRole("button", { name: "在 Antigravity 远程控制里打开" }).click();
  await expect.poll(opens).toEqual(["https://antigravity.google.com"]);
  const paste = rc.getByRole("textbox");
  await paste.fill("https://example.com/r/nope");
  await rc.getByRole("button", { name: "记住" }).click();
  await expect(rc.getByRole("alert")).toContainText("https://antigravity.google.com/r/");
  await paste.fill("https://antigravity.google.com/r/inst-42?p=c%2Fother");
  await rc.getByRole("button", { name: "记住" }).click();
  await expect(rc).toContainText("inst-42");
  await snap(page, "186-remote-control");
  await rc.getByRole("button", { name: "在 Antigravity 远程控制里打开" }).click();
  await expect.poll(opens).toEqual(["https://antigravity.google.com", "https://antigravity.google.com/r/inst-42?p=c%2F6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b"]);

  await opened.getByRole("button", { name: "返回对话" }).click();
  await bot.getByRole("button", { name: /全部对话/ }).click();
  await bot.getByRole("region", { name: "它自己的会话" }).getByRole("button", { name: /写个周报/ }).click();
  await expect(opened.getByText("周报写好了。")).toBeVisible();
  await expect(opened.locator(".shead-line")).toHaveAttribute("title", /读自它的明文记录/);

  await opened.getByRole("button", { name: "返回对话" }).click();
  await bot.getByRole("button", { name: /全部对话/ }).click();
  await bot.getByRole("region", { name: "它自己的会话" }).getByRole("button", { name: /8c3f0c3e/ }).click();
  await expect(opened.locator(".dsh-msg.err")).toContainText("Aide 还读不了");
  await expect(opened.locator(".dsh-msg.user")).toHaveCount(0);
  // Unreadable: red, in the one palette (统一稿 B), in the list and on the header's face.
  await expect(opened.locator(".shead-face .dsh-dot.error")).toHaveCount(1);
  await snap(page, "184-unreadable");
  await app.close();
});

// 工单 #185: Antigravity's plan usage, asked of its server's /usage at its check, on its settings page by group of models.
test("Antigravity's plan usage: by group of models, from its server's /usage", async () => {
  const { app, page } = await launch();
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click({ timeout: 30_000 });
  await page.getByRole("region", { name: /^Antigravity/ }).getByRole("button", { name: "设置" }).click();
  const usage = page.locator(".agent-usage");
  await expect(usage).toContainText("Gemini 周 9%", { timeout: 60_000 });
  await expect(usage).toContainText("Claude/GPT 周 0%");
  await snap(page, "185-usage");
  await app.close();
});

// 工单 #187: connecting to Antigravity as T3 Code, for its models other than Gemini: off until the owner turns it on, told
// what it costs there and then (and behind 说明… before); on, its machine keeps it and says so; off again, Aide's own name.
test("Antigravity as T3 Code: off by default, turned on and off from its settings page", async () => {
  const { app, page } = await launch();
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click({ timeout: 30_000 });
  await page.getByRole("region", { name: /^Antigravity/ }).getByRole("button", { name: "设置" }).click();
  const sec = page.getByRole("region", { name: "以 T3 Code 身份连接" });
  const sw = sec.getByRole("switch", { name: "以 T3 Code 身份连接" });
  await expect(sw).toHaveAttribute("aria-checked", "false", { timeout: 30_000 });
  const cost = sec.getByText("Google 那边看到的是 T3 Code");
  await expect(cost).toBeHidden();
  await sec.getByText("说明…").click();
  await expect(cost).toBeVisible();
  await sec.getByText("说明…").click();
  await expect(cost).toBeHidden();
  // Pressed, it says the cost first; not now leaves it off.
  const ask = sec.getByRole("group", { name: "以 T3 Code 身份连接？" });
  await sw.click();
  await expect(ask).toContainText("Google 那边看到的是 T3 Code");
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await snap(page, "187-client-name-ask");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "187-client-name-ask-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await ask.getByRole("button", { name: "先不开" }).click();
  await expect(ask).toHaveCount(0);
  const named = () =>
    page.evaluate(async () => {
      const r = await fetch("app://aide/api/aide.local.v1.LocalService/ListMachines", { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
      const ms = ((await r.json()).machines ?? []) as { status?: { agents?: { name: string; clientName?: string }[] } }[];
      return ms.flatMap((m) => m.status?.agents ?? []).find((a) => a.name === "antigravity")?.clientName ?? "";
    });
  // Its model menu offers the models it offers Aide: Gemini's (工单 #187 返修: none were offered before).
  const bot = page.getByRole("region", { name: /^Antigravity/ });
  const models = async () => {
    await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click();
    await bot.getByRole("button", { name: "模型", exact: true }).click();
    const items = await page.getByRole("menu", { name: "模型" }).getByRole("menuitemradio").allTextContents();
    await page.keyboard.press("Escape");
    await bot.getByRole("button", { name: "设置" }).click();
    return items.join(" | ");
  };
  await expect.poll(models, { timeout: 30_000 }).toContain("gemini-3.8-pro");
  expect(await models()).not.toContain("claude-opus-5-5");
  expect(await named()).toBe("");
  await sw.click();
  await ask.getByRole("button", { name: "知道了，打开" }).click();
  await expect(sw).toHaveAttribute("aria-checked", "true");
  await expect.poll(named).toBe("t3-code");
  await snap(page, "187-client-name");
  // Checked again as T3 Code: available again once checked, not left unknown.
  await expect(page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first()).toContainText("可以用", { timeout: 30_000 });
  // As T3 Code, Claude's too.
  await expect.poll(models, { timeout: 30_000 }).toContain("claude-opus-5-5");
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click();
  await bot.getByRole("button", { name: "模型", exact: true }).click();
  await snap(page, "187-models");
  await page.keyboard.press("Escape");
  await bot.getByRole("button", { name: "设置" }).click();
  await sw.click();
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await expect.poll(named).toBe("");
  await app.close();
});

