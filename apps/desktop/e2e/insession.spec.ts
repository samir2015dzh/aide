import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// Getting about in an open session: finding words in all of it, going from one message of one's own to the next,
// what is new since it was last read, the rail of its turns, and quoting a reply.

const call = (page: Page, method: string, body: object) =>
  page.evaluate(
    async ([method, body]) => {
      const res = await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      return res.json();
    },
    [method, body] as const,
  );

const menu = (app: ElectronApplication, id: string) => app.evaluate(({ Menu }, id) => Menu.getApplicationMenu()?.getMenuItemById(id)?.click(), id);

const session = async (page: Page, id: string) => (await call(page, "ListSessions", {})).sessions.find((s: { sessionId: string }) => s.sessionId === id);
const done = (page: Page, id: string, turns: number) =>
  expect.poll(async () => { const s = await session(page, id); return s?.status === "SESSION_STATUS_IDLE" ? s.progress.turnCount : 0; }, { timeout: 60_000 }).toBe(turns);

/** A session the owner started, each prompt a turn of it: a script for the stand-in agent. */
async function talk(page: Page, title: string, prompts: string[]): Promise<string> {
  const st = await call(page, "GetStatus", {});
  const started = await call(page, "StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "claude", projectId: "demo", title, prompt: prompts[0] } });
  const id: string = started.session?.sessionId;
  expect(id, JSON.stringify(started)).toBeTruthy();
  await done(page, id, 1);
  for (const [i, text] of prompts.slice(1).entries()) {
    await call(page, "SendMessage", { sessionId: id, text });
    await done(page, id, i + 2);
  }
  return id;
}

const open = async (page: Page, title: string) => (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
const box = (page: Page) => page.locator(".mbox textarea");
const steps = (n: number, of: string) => Array.from({ length: n }, (_, i) => `say ${of} step ${i}\nshell go test ./part${i}`).join("\n");

/** What is marked as the word gone to: its text, its row's, and whether it is in sight, clear of the bar and the message box. */
const marked = (page: Page) =>
  page.evaluate(() => {
    const [r] = (CSS.highlights.get("found-now") ?? new Set()) as Set<Range>;
    if (!r) return null;
    const [at, view, over] = [r.getBoundingClientRect(), document.querySelector(".cscroll")!.getBoundingClientRect(), document.querySelector(".mbox")!.getBoundingClientRect()];
    const row = r.startContainer.parentElement!.closest("[data-step-key]")!;
    const there = document.elementFromPoint(at.left + at.width / 2, at.top + at.height / 2); // not cut off by a fold
    return { text: r.toString(), row: row.textContent!, seen: at.height > 0 && at.top >= view.top + 50 && at.bottom <= over.top && row.contains(there) };
  });

test("find: every place of the words in the whole session, one after the other; again, every task", async () => {
  test.setTimeout(180_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const title = `find-${process.pid}`;
  // Said once in the first turn, far before what opening reads, and once in the last: each in the prompt too.
  await talk(page, title, [`${steps(45, "first")}\nsay a grey **her**on by the water\n${steps(45, "on")}`, steps(40, "second"), `say nothing yet\nsay the Heron is back`]);
  await open(page, title);
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("the Heron is back");
  const shown = Number(await log.getAttribute("data-rows"));
  await box(page).click();

  await menu(app, "find");
  const bar = page.getByRole("search", { name: "在对话里查找" });
  const field = bar.getByRole("textbox");
  await expect(field).toBeFocused();
  await field.fill("heron");
  // In the first prompt its own marks are in the way (her**on), so three: the first reply, the last prompt and reply.
  await expect(bar.getByRole("status")).toHaveText("3/3", { timeout: 30_000 });
  expect(Number(await log.getAttribute("data-rows"))).toBeGreaterThan(shown); // read back to its start
  await expect.poll(() => marked(page)).toEqual({ text: "Heron", row: expect.stringContaining("the Heron is back"), seen: true });
  await snap(page, "find-last");

  await field.press("Enter"); // round to the first
  await expect(bar.getByRole("status")).toHaveText("1/3");
  await expect.poll(() => marked(page)).toEqual({ text: "heron", row: expect.stringContaining("a grey heron by the water"), seen: true });
  await snap(page, "find-first");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "find-first-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await field.press("Enter");
  await expect(bar.getByRole("status")).toHaveText("2/3");
  await expect.poll(() => marked(page)).toEqual({ text: "Heron", row: expect.stringContaining("say the Heron is back"), seen: true });
  await field.press("Shift+Enter");
  await expect(bar.getByRole("status")).toHaveText("1/3");

  // Far down a long message of one's own, folded: opened to show it.
  await field.fill("say on step 44");
  await expect(bar.getByRole("status")).toHaveText("1/1");
  await expect.poll(() => marked(page)).toEqual({ text: "say on step 44", row: expect.any(String), seen: true });
  await page.waitForTimeout(500); // it stays there
  expect((await marked(page))?.seen).toBe(true);
  await snap(page, "find-folded");

  await field.fill("pelican");
  await expect(bar.getByRole("status")).toHaveText("没找到");
  await snap(page, "find-none");
  await field.press("Escape");
  await expect(bar).toHaveCount(0);
  await expect(box(page)).toBeFocused();
  expect(await page.evaluate(() => CSS.highlights.size)).toBe(0);

  // Asked for again from the bar, or where no conversation is in sight: the search of every task.
  await menu(app, "find");
  await expect(field).toBeFocused();
  const search = page.getByRole("dialog", { name: "搜索" });
  await menu(app, "find");
  await expect(search).toBeVisible();
  await expect(bar).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(search).toHaveCount(0);
  await page.getByRole("button", { name: "改动", exact: true }).click();
  await menu(app, "find");
  await expect(search).toBeVisible();
  await app.close();
});

/** The row at the top of the view: its text, and how far under the view's edge it starts. */
const atTop = (page: Page) =>
  page.evaluate(() => {
    const view = document.querySelector(".cscroll")!;
    const top = view.getBoundingClientRect().top;
    const row = [...view.querySelectorAll("[data-step-key]")].find((r) => r.getBoundingClientRect().bottom > top + 20)!;
    return { text: row.textContent!.slice(0, 20), near: Math.abs(row.getBoundingClientRect().top - top) < 30 };
  });
const fromEnd = (page: Page) => page.locator(".cscroll").evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight);

test("from one message of one's own to the one before and the one after, also those not read yet", async () => {
  test.setTimeout(180_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const title = `turns-${process.pid}`;
  await talk(page, title, ["one", "two", "three"].map((x) => steps(45, x)));
  await open(page, title);
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("three step 44");
  const to = (text: string) => expect.poll(() => atTop(page), { timeout: 30_000 }).toEqual({ text: expect.stringContaining(`say ${text} step 0`), near: true });
  await menu(app, "prevTurn");
  await to("three");
  await snap(page, "turn-prev");
  await menu(app, "prevTurn");
  await to("two");
  await menu(app, "prevTurn");
  await to("one"); // read back to it first
  await menu(app, "nextTurn");
  await to("two");
  await menu(app, "nextTurn");
  await to("three");
  await menu(app, "nextTurn"); // past the last, the end
  await expect.poll(() => fromEnd(page)).toBeLessThan(2);
  // In the middle of an answer, up goes to the message it answers.
  await page.locator(".cscroll").hover();
  await page.mouse.wheel(0, -900);
  await expect.poll(() => fromEnd(page)).toBeGreaterThan(500);
  await menu(app, "prevTurn");
  await to("three");
  await app.close();
});

test("the rail at the right: a mark for each message of one's own, what it came to under the pointer, a click goes there", async () => {
  test.setTimeout(180_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1500, height: 900 });
  const title = `rail-${process.pid}`;
  await talk(page, title, [steps(4, "one"), steps(45, "two"), steps(12, "three"), `${steps(30, "four")}\nsay the **last** words`]);
  await open(page, title);
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("the last words");
  const rail = page.getByRole("navigation", { name: "对话的轮次" });
  const marks = rail.getByRole("button");
  // Those not read yet are one mark at the top, which reads them; the person stays where they are.
  const before = marks.and(page.getByRole("button", { name: "更早的轮次" }));
  await expect(marks.last()).toHaveAttribute("aria-current", "true");
  for (let i = 0; i < 9 && (await before.count()); i++) {
    await before.click();
    await page.waitForTimeout(300);
  }
  await expect(marks).toHaveCount(4);
  expect(await fromEnd(page)).toBeLessThan(2);
  const current = () => marks.evaluateAll((all) => all.findIndex((m) => m.hasAttribute("aria-current")));
  const to = (text: string) => expect.poll(() => atTop(page), { timeout: 30_000 }).toEqual({ text: expect.stringContaining(`say ${text} step 0`), near: true });

  await marks.nth(1).hover();
  const tip = page.getByRole("tooltip");
  await expect(tip).toContainText("say two step 0");
  await expect(tip).toContainText("今天");
  await expect(tip).toContainText("秒");
  await marks.nth(1).click();
  await to("two");
  await expect.poll(current).toBe(1);
  await marks.nth(3).hover();
  await expect(tip).toContainText("the last words"); // as it reads, without its marks
  await snap(page, "rail");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "rail-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await marks.nth(3).click();
  await to("four");
  await expect.poll(current).toBe(3);
  // Scrolled by hand, it follows.
  await page.locator(".cscroll").hover();
  await expect(tip).toHaveCount(0);
  await page.mouse.wheel(0, -200);
  await expect.poll(current).toBe(2);
  // Where the conversation leaves little room beside it, the marks are short and over none of its words.
  await page.setViewportSize({ width: 1000, height: 800 });
  await expect.poll(async () => {
    const [mark, row] = [await marks.first().boundingBox(), await log.boundingBox()];
    return mark!.x - (row!.x + row!.width);
  }).toBeGreaterThanOrEqual(-4);
  await snap(page, "rail-narrow");
  await app.close();
});

test("a line over what is new since the session was last read, which opens there; not for what comes while it is open", async () => {
  test.setTimeout(180_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const title = `news-${process.pid}`;
  const other = `never-${process.pid}`;
  const id = await talk(page, title, [steps(30, "old")]);
  await talk(page, other, ["say never opened", "say nor read"]);
  const log = page.getByRole("log", { name: "对话" });
  const line = page.getByRole("separator", { name: "从这里开始是新的" });

  // Never opened: nothing says what is new in it.
  await open(page, other);
  await expect(log).toContainText("nor read");
  await expect(line).toHaveCount(0);

  await open(page, title);
  await expect(log).toContainText("old step 29");
  await expect(line).toHaveCount(0);
  // What comes while it is in front is no news.
  await call(page, "SendMessage", { sessionId: id, text: "say seen as it came" });
  await expect(log.locator(".am").last()).toContainText("seen as it came");
  await done(page, id, 2);
  await expect(line).toHaveCount(0);

  // Another turn while it is not looked at, longer than a screen: it opens at the first of it, under the message that asked.
  await open(page, other);
  await expect(log).toContainText("nor read");
  await call(page, "SendMessage", { sessionId: id, text: steps(30, "new") });
  await done(page, id, 3);
  await open(page, title);
  await expect(line).toBeVisible();
  await expect.poll(async () => (await atTop(page)).text).toContain("从这里开始是新的new step 0".slice(0, 20));
  await expect(line).toBeInViewport();
  await expect(line).toHaveCount(1);
  await snap(page, "newline");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "newline-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await page.locator(".tobottom.on").click();
  await expect(log).toContainText("new step 29");

  // Read now: gone the next time, which opens at the end.
  await open(page, other);
  await expect(log).toContainText("nor read");
  await open(page, title);
  await expect(log).toContainText("new step 29");
  await expect(line).toHaveCount(0);
  expect(await fromEnd(page)).toBeLessThan(2);

  // Less than a screen: the line is there, and the session opens at its end.
  await open(page, other);
  await expect(log).toContainText("nor read");
  await call(page, "SendMessage", { sessionId: id, text: "say one short thing" });
  await done(page, id, 4);
  await open(page, title);
  await expect(line).toBeInViewport();
  await expect.poll(() => fromEnd(page)).toBeLessThan(2);
  await snap(page, "newline-short");
  await app.close();
});

test("a part of a reply is quoted in the message box, after what is written there", async () => {
  test.setTimeout(120_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const title = `quote-${process.pid}`;
  const id = await talk(page, title, ["say The first point.\nsay The second point."]);
  await open(page, title);
  const log = page.getByRole("log", { name: "对话" });
  const bar = page.getByRole("toolbar", { name: "伴随小助手" });
  const quote = bar.getByRole("button", { name: "引用" });
  const select = (text: string) => log.locator(".am p").filter({ hasText: text }).click({ clickCount: 3 });
  await select("The first point.");
  await expect(quote).toBeVisible();
  await snap(page, "quote-bar");
  await quote.click();
  await expect(bar).toHaveCount(0);
  await expect(box(page)).toBeFocused();
  await expect(box(page)).toHaveValue("> The first point.\n\n");
  await page.keyboard.type("Why?");
  await expect(box(page)).toHaveValue("> The first point.\n\nWhy?");
  await select("The second point.");
  await quote.click();
  await expect(box(page)).toHaveValue("> The first point.\n\nWhy?\n\n> The second point.\n\n");
  await snap(page, "quote-box");

  // One's own words are not quoted; nor anything where no message can be written.
  await log.locator(".um .bub").click({ clickCount: 3 });
  await expect(bar).toBeVisible();
  await expect(quote).toHaveCount(0);
  await call(page, "ArchiveSession", { sessionId: id });
  await expect(box(page)).toHaveCount(0);
  await select("The first point.");
  await expect(bar).toBeVisible();
  await expect(quote).toHaveCount(0);
  await app.close();
});
