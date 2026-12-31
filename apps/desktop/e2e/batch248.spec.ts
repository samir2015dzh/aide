import { expect, test } from "@playwright/test";
import { cli, launch, sessionList, snap, sys } from "./app";

// 工单 #248, after hermesh #144 / #147 and dsh-rewind v0.27: what a turn hands over shows as tags under its reply; the
// changes read by directory; a whole turn, question and answer, copies at once; and a sent message's rewind sits in
// its actions, addressed by the message's own event (its durable id), not the turn number shown.

type Event = { seq: number; type: string; text?: string };
const events = async (id: string): Promise<Event[]> => JSON.parse(await cli("session", "events", id, "-o", "json", "--limit", "500")).events;

test("a turn's deliverables are tags that open it in the changes, read by directory; Copy Turn copies question and answer", async () => {
  const title = "交付标签";
  const prompt = [
    "write docs/plan.md # 方案",
    "write src/ui/app.js const a = 1;",
    "write src/ui/view.js const v = 2;",
    "write src/main.js main();",
    "write NOTES.txt 记一笔",
    "say 先写好了文件。",
    "shell ls",
    "say 都好了：[方案](docs/plan.md)、[原型](out/demo.html)，PR 见 [#12](https://example.com/org/repo/pull/12)；截图 ![图](shot.png)，代码在 `[x](src/main.js)`。",
  ].join("\n");
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", prompt, "--wait", "-o", "json"));
  expect(started.session.status).toBe("idle");

  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    const reply = log.locator(".am.end");
    await expect(reply).toContainText("都好了");

    // ① The tags: the two files and the page linked, in order; not the picture, nor what is in code.
    const tags = reply.getByRole("list", { name: "这一轮交付的文件和链接" });
    await expect(tags.locator(".am-dlv-i")).toHaveText(["plan.md", "demo.html", "#12"]);
    await expect(tags.getByRole("button", { name: "#12" })).toHaveAttribute("title", "https://example.com/org/repo/pull/12");
    await expect(tags.getByRole("button", { name: "plan.md" })).toHaveAttribute("title", "在改动里打开 docs/plan.md");
    await expect(log.locator(".am:not(.end)").getByRole("list", { name: "这一轮交付的文件和链接" })).toHaveCount(0);
    await snap(page, "248-deliverables");

    // A file's tag opens the changes at it: shown, its directory open; ② the files by directory, the top first.
    await tags.getByRole("button", { name: "plan.md" }).click();
    const changes = page.getByRole("region", { name: "改动" });
    const plan = changes.getByRole("group", { name: "docs/plan.md" });
    await expect(plan).toHaveClass(/focused/);
    await expect(plan).toContainText("# 方案");
    const dirs = changes.locator(".chg-dh");
    await expect(dirs).toHaveText([/（项目根目录）\s*1 个文件/, /^docs\s*1 个文件/, /^src\s*1 个文件/, /^src\/ui\s*2 个文件/]);
    const ui = changes.getByRole("group", { name: "目录 src/ui" });
    await expect(ui.locator(".chg-path")).toHaveText(["app.js", "view.js"]);
    await expect(ui.locator(".chg-path").first()).toHaveAttribute("title", "src/ui/app.js");
    await snap(page, "248-changes-by-dir");
    await ui.locator(".chg-dh").click();
    await expect(ui.locator(".chg-dh")).toHaveAttribute("aria-expanded", "false");
    await expect(ui.getByRole("group", { name: "src/ui/app.js" })).toHaveCount(0);
    await expect(changes.getByRole("group", { name: "src/main.js" })).toBeVisible();

    // A file not among the changes: the panel says so and offers its path.
    await page.getByRole("button", { name: /^改动/ }).click();
    await expect(changes).toBeHidden();
    await tags.locator(".am-dlv-i", { hasText: "demo.html" }).click();
    await expect(changes.getByRole("status")).toContainText("「demo.html」不在这个任务的改动里");
    await changes.getByRole("button", { name: sys("拷贝路径", "复制路径") }).click();
    await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toBe("out/demo.html");
    await snap(page, "248-not-in-changes");
    await page.getByRole("button", { name: /^改动/ }).click();

    // ③ Copy copies the whole reply; Copy Turn the question with it.
    const said = "先写好了文件。\n\n都好了：[方案](docs/plan.md)、[原型](out/demo.html)，PR 见 [#12](https://example.com/org/repo/pull/12)；截图 ![图](shot.png)，代码在 `[x](src/main.js)`。";
    const crlf = (s: string) => s.replace(/\r\n/g, "\n"); // Windows' clipboard ends its lines with CRLF
    await reply.hover();
    await reply.getByRole("button", { name: sys("拷贝", "复制"), exact: true }).click();
    await expect.poll(async () => crlf(await app.evaluate(({ clipboard }) => clipboard.readText()))).toBe(said);
    await reply.hover();
    await snap(page, "248-copy-turn");
    await reply.getByRole("button", { name: sys("拷贝整轮", "复制整轮") }).click();
    await expect.poll(async () => crlf(await app.evaluate(({ clipboard }) => clipboard.readText()))).toBe(`提问：\n\n${prompt}\n\n回答：\n\n${said}`);
  } finally {
    await app.close();
  }
});

test("a sent message's rewind sits in its actions and goes back to before that message, by its event, after a rollback elsewhere", async () => {
  const title = "按消息回滚";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", "write a.txt one\nsay 第一轮", "--wait", "-o", "json"));
  const id = started.session.session_id;
  await cli("session", "send", id, "--wait", "--message", "write b.txt two\nsay 第二轮");
  await cli("session", "send", id, "--wait", "--message", "write c.txt three\nsay 第三轮");
  const get = async () => JSON.parse(await cli("session", "get", id, "-o", "json")).session;

  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    await expect(log).toContainText("第三轮");
    // ④ Each stored message is addressed by its event: its seq, as the machine records it.
    const seqOf = async (start: string) => String((await events(id)).filter((e) => e.type === "user_message" && e.text?.startsWith(start)).at(-1)!.seq);
    const second = log.locator(".um").filter({ hasText: "write b.txt two" });
    await expect(second).toHaveAttribute("data-message-seq", await seqOf("write b.txt two"));
    await second.hover();
    const slot = second.locator('[data-slot="user-actions"]');
    for (const name of [sys("拷贝", "复制"), "回滚到这条消息之前", "从这里分叉"]) await expect(slot.getByRole("button", { name, exact: true })).toBeVisible();
    await snap(page, "248-user-actions");

    // Elsewhere (the command line, as another device would), back to turn 1 and on: turn 2 again, by another message.
    await cli("session", "rollback", id, "--turn", "1", "--yes");
    await cli("session", "send", id, "--wait", "--message", "write d.txt four\nsay 新第二轮");
    await expect(log).toContainText("新第二轮");
    const again = log.locator(".um").filter({ hasText: "write d.txt four" });
    await expect(again).toHaveAttribute("data-message-seq", await seqOf("write d.txt four"));
    await second.hover();
    await expect(second.getByRole("button", { name: "回滚到这条消息之前" })).toHaveCount(0);

    // Its rewind goes back to before it: turn 1's work, the rollback the machine records to the end of turn 1.
    await again.hover();
    await again.locator('[data-slot="user-actions"]').getByRole("button", { name: "回滚到这条消息之前" }).click();
    const sheet = page.getByRole("dialog");
    await expect(sheet).toContainText("回滚到第 2 轮之前？");
    await sheet.getByRole("button", { name: "回滚", exact: true }).click();
    await expect.poll(async () => (await get()).turns).toBe(1);
    await expect(log).toContainText("已回滚到第 1 轮：上面第 2–2 轮已丢弃。");
    const back = (await events(id)).filter((e) => e.type === "rolled_back");
    expect(back.map((e) => (e as unknown as { to_turn: number; last_turn: number }))).toMatchObject([{ to_turn: 1, last_turn: 3 }, { to_turn: 1, last_turn: 2 }]);
  } finally {
    await app.close();
  }
});
