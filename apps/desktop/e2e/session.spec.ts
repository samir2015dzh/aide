import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { cli, fixture, launch, onWindows, shownOpacity, snap, thisComputer, sessionList, navTo, openFromSearch, sys } from "./app";

// The session page: the conversation, the changes, the info panel, and the
// control area where the owner answers the agent or stops it.

async function open(page: Page, title: string) {
  await (await sessionList(page)).getByText(title, { exact: true }).click();
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
}

/** The session's title line: just its name (the status is in the list and the bottom bar). */
function titleLine(page: Page, title: string) {
  return page.getByRole("heading", { name: title }).locator("..");
}

/** The session's settings (工单 #90): a menu from the toolbar's gear, opened if it is not. */
async function settings(page: Page) {
  const gear = page.getByRole("button", { name: "会话设置" });
  if ((await gear.getAttribute("aria-expanded")) !== "true") await gear.click();
  return page.getByRole("dialog", { name: "会话设置" });
}

async function status(title: string): Promise<string> {
  return JSON.parse(await cli("session", "get", fixture.sessions[title], "-o", "json")).session.status;
}

for (const language of ["zh-Hans", "en"]) {
  test(`a missing worktree base shows the project, ref and recovery advice (${language})`, async () => {
    const title = `缺少基准引用-${language}`;
    const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", title, "--base", "ios-v0.12.2", "--prompt", "say original task", "-o", "json"));
    const id = started.session.session_id;
    await expect.poll(async () => JSON.parse(await cli("session", "get", id, "-o", "json")).session.status).toBe("crashed");
    const { app, page } = await launch(fixture.socket, { systemLanguages: [language] });
    try {
      await (await sessionList(page)).getByText(title, { exact: true }).click();
      const failure = page.getByRole("alert");
      await expect(failure).toContainText(language === "en" ? "The worktree’s base ref was not found" : "无法创建工作目录：找不到基准引用");
      await expect(failure).toContainText('project "demo"');
      await expect(failure).toContainText('base ref "ios-v0.12.2"');
      await expect(failure).toContainText(language === "en" ? "is on the project’s remote" : "项目的远端仓库里有这个分支或 tag");
      await expect(failure).toContainText(language === "en" ? "in this task to retry the original request" : "再在这个任务里发一条消息，重试原来的请求");
      await expect(failure).not.toContainText(language === "en" ? "Aide Settings" : "Aide 设置");
      await expect(failure).not.toContainText("git branch");
    } finally {
      await app.close();
    }
  });
}

test("a finished session shows both turns, what the agent did, and that it is done", async () => {
  const { app, page } = await launch();
  await open(page, "写 hello");
  const log = page.getByRole("log", { name: "对话" });
  // A time line before the first turn only (the second came right after), and no names on the messages.
  await expect(log.locator(".tdiv")).toHaveCount(1);
  await expect(log.locator(".tdiv")).toHaveText(/^今天 \d\d:\d\d$/);
  await expect(log).not.toContainText("Gemini CLI");
  await expect(log).toContainText("先写文件");
  // The edit and the command right after it are one step; opened, each in Chinese, without the agent's tool name.
  const step = log.getByRole("button", { name: "编辑了 1 个文件、运行了 1 条命令" });
  await expect(step).toHaveAttribute("aria-expanded", "false");
  // A step is a grey line a size below the agent's words: no icon, only the caret after it.
  await expect(step.locator("svg")).toHaveCount(1);
  await expect(step.locator("svg")).toHaveClass(/chev/);
  const size = (l: typeof step) => l.evaluate((el) => parseFloat(getComputedStyle(el).fontSize));
  expect(await size(step)).toBeLessThan(await size(log.locator(".am").first()));
  // The text keeps to a column of at most 730, so lines stay short enough to read.
  expect(await log.evaluate((el) => el.getBoundingClientRect().width)).toBeLessThanOrEqual(730);
  await step.click();
  await expect(log.getByRole("button", { name: /^已编辑\s*hello\.txt/ }).first()).toBeVisible();
  await expect(log.getByRole("button", { name: /^已运行\s*echo ran > ran\.txt/ })).toBeVisible();
  // A command reads as code, in the mono face and in colour; what other tools acted on stays plain.
  const command = log.getByRole("button", { name: /^已运行\s*echo ran > ran\.txt/ }).locator("code.cmd");
  await expect(command.locator(".hl")).toBeVisible();
  expect(await command.evaluate((el) => getComputedStyle(el).fontFamily)).toMatch(/SF Mono/);
  await expect(log.getByRole("button", { name: /^已编辑\s*hello\.txt/ }).first().locator("code")).toHaveCount(0);
  await expect(log).not.toContainText("Write hello.txt");
  await expect(log).toContainText("改好了");
  // A turn that went well ends without a line of its own.
  await expect(log).not.toContainText("轮完成");
  await expect(page.getByText("这一轮做完了。bot 再发消息时，会在这个任务里接着做。")).toBeVisible();
  await expect(page.getByRole("region", { name: "这一轮" })).toHaveCount(0);
  await snap(page, "session-chat");

  // A tool's output opens under it.
  const shell = log.getByRole("button", { name: /^已运行.*echo ran/ });
  await shell.click();
  await expect(shell).toHaveAttribute("aria-expanded", "true");

  // A turn that writes several times is one reply: only its last words keep room below for when and Copy.
  const early = log.locator(".am").filter({ hasText: "先写文件" });
  const reply = log.locator(".am").filter({ has: page.locator(".md", { hasText: /^好了$/ }) });
  await expect(early.locator(".msg-act")).toHaveCount(0);
  await expect(log.locator(".am .msg-act")).toHaveCount(2);
  await expect(early).toHaveCSS("margin-bottom", "0px");
  await expect(reply).toHaveCSS("margin-bottom", "21px");
  // Copy shows under a message on hover: under the bubble's right edge, under the reply's text on the left.
  for (const [msg, edge] of [[log.locator(".um").first(), "right"], [reply, "left"]] as const) {
    const copy = msg.getByRole("button", { name: sys("拷贝", "复制"), exact: true });
    await page.mouse.move(0, 0);
    await expect(copy.locator("..")).toHaveCSS("opacity", "0");
    // Hover again if it goes, as it has on a busy Windows runner.
    await expect(async () => {
      await msg.hover();
      await expect(copy.locator("..")).toHaveCSS("opacity", "1", { timeout: 2_000 });
    }).toPass({ timeout: 15_000 });
    const m = (await msg.boundingBox())!;
    const c = (await copy.boundingBox())!;
    expect(c.y).toBeGreaterThanOrEqual(m.y + m.height);
    expect(Math.abs(edge === "right" ? c.x + c.width - (m.x + m.width) : c.x - m.x)).toBeLessThan(8);
  }
  // Both say when they were sent there too, as time ago: after Copy under the reply.
  for (const msg of [log.locator(".um").first(), reply]) {
    await msg.hover();
    await expect(msg.locator(".msg-act")).toHaveText(/^(刚刚|\d+ 分钟前)$/);
  }
  const copyBox = (await reply.getByRole("button", { name: sys("拷贝", "复制"), exact: true }).boundingBox())!;
  expect((await reply.locator(".msg-time").boundingBox())!.x).toBeGreaterThan(copyBox.x);
  await app.close();
});

test("the page is the conversation alone: no tabs, and no line or link after a finished turn", async () => {
  const { app, page } = await launch();
  await open(page, "写 hello");
  await expect(page.getByRole("tab")).toHaveCount(0);
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("改好了");
  await expect(log).not.toContainText("轮完成");
  await expect(log.getByRole("button", { name: "查看改动" })).toHaveCount(0);
  await app.close();
});

// The title as macOS draws a window's: 14px medium, bright in the front
// window and grey while another window has the focus. (The test windows open
// behind and never take the focus, so the test tells the window it got it.)
test("the title is 13px semibold (macOS's headline, 工单 #95), bright in front and grey while the window is behind", async () => {
  test.skip(onWindows, "windows-latest moves the focus between windows unreliably: the title greyed in 2 of 3 runs");
  const { app, page } = await launch();
  await open(page, "写 hello");
  const title = page.getByRole("heading", { name: "写 hello" });
  expect(await title.evaluate((e) => [getComputedStyle(e).fontSize, getComputedStyle(e).fontWeight])).toEqual(["14px", "600"]);
  const colour = () => title.evaluate((e) => getComputedStyle(e).color);
  const tell = (event: "focus" | "blur") =>
    app.evaluate(({ BrowserWindow }, event) => {
      const win = BrowserWindow.getAllWindows()[0];
      win.isFocused = () => event === "focus";
      win.emit(event);
    }, event);
  const behind = await colour();
  await tell("focus");
  await expect.poll(colour).not.toBe(behind);
  const front = await colour();
  // In front: Fluent primary text (#201f1e, low luminance); behind: muted secondary grey (#605e5c, higher luminance).
  const chan = (c: string) => (c.match(/\d+/g) ?? []).slice(0, 3).map(Number).reduce((a, b) => a + b, 0);
  expect(chan(behind)).toBeGreaterThan(chan(front));
  await tell("blur");
  await expect.poll(colour).toBe(behind);
  await app.close();
});

test("the session's review opens from under its card, as Markdown, with the suggested prompt to copy", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 800 });
  await open(page, "写 hello");
  await settings(page);
  // Its links are rows under one heading (工单 #193), not a section each.
  const review = page.getByRole("complementary", { name: "更多" });
  await expect(page.getByRole("complementary", { name: "复盘" })).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "拉取请求" })).toHaveCount(0);
  await review.getByRole("button", { name: "复盘这个任务" }).click();
  // The machine's review of the session's events, as it goes into a delivery record.
  const dialog = page.getByRole("dialog", { name: "复盘" });
  await expect(dialog.getByRole("heading", { name: /^Session insights: 写 hello/ })).toBeVisible();
  await expect(dialog.getByRole("table").first()).toContainText("Turns");
  await expect(dialog.getByRole("heading", { name: "Suggested prompt" })).toBeVisible();
  await expect(dialog).toContainText("say 先写文件");
  await dialog.getByRole("button", { name: sys("拷贝改进版派单提示", "复制改进版派单提示") }).click();
  await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toMatch(/^say 先写文件/);
  await dialog.getByRole("button", { name: "关闭" }).click();
  await expect(dialog).toHaveCount(0);
  await app.close();
});

test("the session's settings are in a menu with what a glance needs; its list is beside it, and the toolbar hides the list", async () => {
  const { app, page } = await launch();
  // The list docks only when there is room beside the conversation, regardless of the runner's display size.
  await page.setViewportSize({ width: 1440, height: 800 });
  await open(page, "写 hello");
  const card = page.getByRole("complementary", { name: "任务信息" });
  const list = page.getByRole("complementary", { name: "会话列表" });
  const toggle = page.getByRole("button", { name: "会话列表", exact: true });
  // Opened from the task column, the sessions to switch to are that column: no second list on the right, nor its
  // toggle or its 新会话 (工单 #193).
  await expect(page.getByRole("list", { name: "任务" })).toBeVisible();
  await expect(list).toHaveCount(0);
  await expect(toggle).toHaveCount(0);
  await snap(page, "session-task-column");
  // Opened from anywhere else (the search), the list is beside it.
  await navTo(page, /^概览/);
  await openFromSearch(page, "写 hello");
  await expect(page.getByRole("heading", { name: "写 hello" })).toBeVisible();
  await expect(list).toBeVisible();
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  // The settings show only when asked for (工单 #90).
  await expect(card).toHaveCount(0);
  const menu0 = await settings(page);
  await expect(card).toBeVisible();
  // Its environment, one row each, under a title: who started it, with what, on which machine, in which project, on which branch
  // (a worktree session's own). No state, turns or changes: the list and the conversation say those.
  await expect(card.getByRole("heading", { name: "环境" })).toBeVisible();
  const branch = `aide/${fixture.sessions["写 hello"]}`;
  await expect(card.getByRole("listitem")).toHaveText([/bot 发起$/, "Gemini CLI 执行", thisComputer, "demo", branch]);
  await expect(card).not.toContainText("已完成");
  await expect(card).not.toContainText("轮");
  await expect(card).not.toContainText("tokens");
  // Every row the same height, its icon the same size.
  const rows = card.getByRole("listitem");
  const heights = await rows.evaluateAll((els) => els.map((el) => el.getBoundingClientRect().height));
  expect(new Set(heights).size).toBe(1);
  const icons = await rows.evaluateAll((els) => els.map((el) => el.querySelector(".bav-mark, svg, img, .av")!.getBoundingClientRect().width));
  expect(new Set(icons)).toEqual(new Set([16]));
  // Under it, the session's context: the model it runs on, and its reasoning effort, which the agent
  // doesn't tell, so it follows the agent's own. The same width and rows, 8 apart.
  const context = page.getByRole("complementary", { name: "上下文" });
  await expect(context.getByRole("heading", { name: "上下文" })).toBeVisible();
  await expect(context.getByRole("listitem")).toHaveText(["gemini-3-pro", "推理强度 跟随 Gemini CLI"]);
  const env = (await card.boundingBox())!;
  const below = (await context.boundingBox())!;
  expect([below.x, below.width]).toEqual([env.x, env.width]);
  expect(below.y).toBeGreaterThanOrEqual(env.y + env.height);
  const contextRows = await context.getByRole("listitem").evaluateAll((els) => els.map((el) => el.getBoundingClientRect().height));
  expect(new Set([...heights, ...contextRows]).size).toBe(1);
  // A long value is cut short; hovered, it shows whole (the project: its folder).
  await expect(card.getByRole("button", { name: branch })).toHaveAttribute("title", branch);
  await expect(card.getByRole("button", { name: "demo" })).toHaveAttribute("title", onWindows ? /^[A-Z]:\\.+/ : /^\/.+/);

  // The project and the branch open a menu of what to do with them; this Mac's project can open its folder too.
  await card.getByRole("button", { name: "demo" }).click();
  const menu = page.getByRole("menu", { name: "项目" });
  await expect(menu.getByRole("menuitem")).toHaveText([sys("拷贝项目路径", "复制项目路径"), onWindows ? "在文件资源管理器中打开" : "在访达中打开", "在终端中打开"]);
  // Right under the project, from its left edge, inside the window.
  await menu.evaluate((el) => Promise.all(el.getAnimations().map((x) => x.finished))); // it rises into place
  const anchor =(await card.getByRole("button", { name: "demo" }).boundingBox())!;
  const box = (await menu.boundingBox())!;
  expect(Math.abs(box.x - anchor.x)).toBeLessThan(2);
  expect(box.y - (anchor.y + anchor.height)).toBeGreaterThanOrEqual(0);
  expect(box.y - (anchor.y + anchor.height)).toBeLessThan(8);
  expect(box.x + box.width).toBeLessThanOrEqual(page.viewportSize()?.width ?? (await page.evaluate(() => innerWidth)));
  await menu.getByRole("menuitem", { name: sys("拷贝项目路径", "复制项目路径") }).click();
  await expect(menu).toHaveCount(0);
  await expect(page.getByRole("status")).toContainText(sys("已拷贝", "已复制"));
  expect(await app.evaluate(({ clipboard }) => clipboard.readText())).toBe(await card.getByRole("button", { name: "demo" }).getAttribute("title"));
  await card.getByRole("button", { name: branch }).click();
  const branchMenu = page.getByRole("menu", { name: "分支" });
  await expect(branchMenu.getByRole("menuitem")).toHaveText([sys("拷贝分支名称", "复制分支名称"), "推送分支"]);
  await page.keyboard.press("Escape");
  await expect(branchMenu).toHaveCount(0);
  await card.getByRole("button", { name: branch }).click();
  await page.getByRole("menuitem", { name: sys("拷贝分支名称", "复制分支名称") }).click();
  await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toBe(branch);
  // The machine's settings are a click away, on its own page.
  const [machineSettings] = await Promise.all([app.waitForEvent("window"), card.getByRole("button", { name: "机器设置" }).click()]);
  await machineSettings.waitForLoadState();
  expect(machineSettings.url()).toMatch(/#settings\/machines\/.+/);
  await machineSettings.close();
  // Its checkpoints, one a turn (工单 #195): when, in the words of a time ("刚刚", not hours since 1970), each row as
  // tall as its two lines, none over the next.
  const cps = page.getByRole("complementary", { name: "检查点" }).getByTestId("checkpoint-row");
  await expect(cps).toHaveCount(2);
  await expect(cps.first()).toContainText(/第 2 轮 · (刚刚|\d+ 分钟前)/);
  await expect(cps.first()).not.toContainText(/\d{3,}:\d\d/);
  const cpBoxes = await cps.evaluateAll((els) => els.map((el) => { const r = el.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, inner: el.scrollHeight }; }));
  for (const [i, b] of cpBoxes.entries()) {
    expect(b.inner).toBeLessThanOrEqual(b.bottom - b.top + 1);
    if (i > 0) expect(b.top).toBeGreaterThanOrEqual(cpBoxes[i - 1].bottom - 1);
  }
  await snap(page, "session-info");
  // Esc puts the menu away; the list stays, the conversation keeping clear of it.
  await page.keyboard.press("Escape");
  await expect(menu0).toHaveCount(0);
  const c = (await list.boundingBox())!;
  const log = (await page.getByRole("log", { name: "对话" }).boundingBox())!;
  expect(log.x + log.width).toBeLessThanOrEqual(c.x);

  // The toggle is a toolbar button the size of the settings' gear beside it, highlighted only while the info shows.
  const left = (await page.getByRole("button", { name: "会话设置" }).boundingBox())!;
  const right = (await toggle.boundingBox())!;
  expect([right.width, right.height]).toEqual([left.width, left.height]);
  const fill = () => toggle.evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(await fill()).not.toBe("rgba(0, 0, 0, 0)");
  await toggle.click();
  await expect(list).toHaveCount(0);
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await page.mouse.move(0, 0);
  await expect.poll(fill).toBe("rgba(0, 0, 0, 0)");
  await snap(page, "session-chat");
  // The owner's messages are a quiet grey bubble with the page's own words, as Grok's (the owner's ruling, 2026-11-19); a dark grey in the dark.
  const bubble = page.getByRole("log", { name: "对话" }).locator(".um .bub").first();
  const colors = () => bubble.evaluate((el) => [getComputedStyle(el).backgroundColor, getComputedStyle(el).color]);
  // Owner bubble in Fluent blue #0078d4 with white text, light and dark (工单 #101 / #109).
  expect(await colors()).toEqual(["rgb(0, 120, 212)", "rgb(255, 255, 255)"]);
  await page.emulateMedia({ colorScheme: "dark" });
  await expect.poll(colors).toEqual(["rgb(0, 120, 212)", "rgb(255, 255, 255)"]);
  await snap(page, "session-chat-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await toggle.click();
  await expect(list).toBeVisible();
  await app.close();
});

test("a session in a GitHub repository says which one and from which branch; its branch is pushed only when asked", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 800 });
  await open(page, "来自 GitHub");
  await settings(page);
  const card = page.getByRole("complementary", { name: "任务信息" });
  const branch = `aide/${fixture.sessions["来自 GitHub"]}`;
  await expect(card.getByRole("listitem")).toHaveText([/bot 发起$/, "Gemini CLI 执行", thisComputer, "github.acme.widget", "GitHub 仓库 acme/widget，从 main 开始", branch]);
  const bare = path.join(fixture.github, "acme", "widget.git");
  const pushed = () => {
    try {
      return execFileSync("git", ["-C", bare, "rev-parse", "--verify", "--quiet", `refs/heads/${branch}`]).toString().trim() !== "";
    } catch {
      return false;
    }
  };
  expect(pushed()).toBe(false);
  await card.getByRole("button", { name: branch }).click();
  const menu = page.getByRole("menu", { name: "分支" });
  await expect(menu.getByRole("menuitem")).toHaveText([sys("拷贝分支名称", "复制分支名称"), "推送分支", "推送并打开拉取请求"]);
  await menu.getByRole("menuitem", { name: "推送分支" }).click();
  await expect(page.getByRole("status")).toContainText(`已推送 ${branch}`);
  expect(pushed()).toBe(true);
  await app.close();
});

test("failed sessions tell what went wrong and what to do; an archived one says it is read-only", async () => {
  const { app, page } = await launch();
  await open(page, "崩溃");
  await expect(titleLine(page, "崩溃")).toHaveText("崩溃");
  // Said once, in a quiet card where the reply would be: what happened to the coding agent, who goes on, the agent's words folded under 详情, and 归档.
  const failed = page.getByRole("alert");
  await expect(failed).toContainText("Gemini CLI 意外退出了");
  await expect(failed).not.toContainText("已崩溃"); // the sidebar says so
  await expect(failed.locator(".qf-ic")).toHaveCSS("color", /^rgb\((164, 38, 44|197, 15, 31|255, 107, 117)\)$/); // red only in its mark (Fluent red, 工单 #109)
  await expect(failed.locator(".qf-title")).not.toHaveCSS("color", /^rgb\((164, 38, 44|197, 15, 31|255, 107, 117)\)$/);
  await expect(failed).toContainText("bot 再发消息就会从这里接着做，之前的改动都还在。");
  await expect(failed).not.toContainText("exit status");
  await failed.getByRole("button", { name: /详情/ }).click();
  await expect(failed).toContainText("agent process exited unexpectedly");
  await expect(failed.getByRole("button", { name: "归档" })).toBeVisible();
  await snap(page, "session-crashed");

  await open(page, "限流");
  await expect(titleLine(page, "限流")).toHaveText("限流");
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).not.toContainText("第 1 轮失败"); // not said twice
  await expect(page.getByRole("alert")).toContainText("Gemini CLI 触发了限流");
  await expect(log).not.toContainText("出错了"); // nor as a line above the card
  await expect(page.getByRole("alert")).toContainText("bot 再发消息就会从这里接着做");
  await snap(page, "session-failed");

  await page.getByRole("button", { name: "显示已归档" }).click();
  await open(page, "归档的");
  await expect(page.getByText("已归档：只读，副本已释放，改动还在分支上。")).toBeVisible();
  await expect(page.getByRole("button", { name: "取消归档" }).last()).toBeVisible();
  await snap(page, "session-archived");
  await app.close();
});

test("a question waits in the control area; the owner picks an option by key and answers", async () => {
  const { app, page } = await launch();
  await open(page, "选颜色");
  const ctl = page.getByRole("region", { name: "这一轮" });
  await expect(ctl).toContainText("Gemini CLI 问你");
  await expect(ctl).toContainText("选哪个颜色");
  await expect(ctl).toContainText("等你回答");
  await expect(ctl).toContainText("还剩");
  const answer = ctl.getByRole("button", { name: /^回答/ });
  await expect(answer).toBeDisabled();
  await snap(page, "session-question");

  await page.keyboard.press("1");
  await expect(ctl.getByRole("radio", { name: /红/ })).toHaveAttribute("aria-checked", "true");
  await expect(ctl.getByRole("radio", { name: /蓝/ })).toHaveAttribute("aria-checked", "false");
  await page.keyboard.press("2");
  await expect(ctl.getByRole("radio", { name: /蓝/ })).toHaveAttribute("aria-checked", "true");
  await page.keyboard.press("1");
  // The form's second field (free text) is one the agent does not require.
  await expect(ctl).toContainText("可选");
  await expect(answer).toBeEnabled();
  await snap(page, "session-question-chosen");
  // Answered, it fades as it was, out of everyone's way.
  await page.evaluate(() => {
    const seen = new MutationObserver(() => {
      const el = document.querySelector<HTMLElement>(".cbar.q.leaving");
      if (el) document.documentElement.dataset.asked = `${el.inert} ${el.getAnimations().map((a) => (a as CSSAnimation).animationName)}`;
    });
    seen.observe(document.body, { childList: true, subtree: true });
  });
  await page.keyboard.press("Enter");

  await expect(page.getByRole("status")).toContainText("已回答，Gemini CLI 继续工作");
  await expect(ctl.getByText("选哪个颜色")).toHaveCount(0);
  await expect(page.locator("html")).toHaveAttribute("data-asked", "true cbar-out");
  await expect(page.locator(".cbar.leaving")).toHaveCount(0);
  await expect.poll(() => status("选颜色")).not.toBe("waiting_input");
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("你回答：红");
  await expect(log).toContainText("answer: v-红");
  await app.close();
});

test("a session worked on in place shows the branch its folder is on, or that it is no git repository; another machine's can only be copied", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 800 });
  const card = page.getByRole("complementary", { name: "任务信息" });
  await open(page, "就地");
  await settings(page);
  await expect(card.getByRole("listitem")).toHaveText([/bot 发起$/, "Gemini CLI 执行", thisComputer, "live", "feature/card"]);
  await open(page, "不在仓库里");
  await settings(page);
  await expect(card.getByRole("listitem")).toHaveText([/bot 发起$/, "Gemini CLI 执行", thisComputer, "notes", "不是 Git 仓库"]);
  // No branch, nothing to pick.
  await expect(card.getByRole("button", { name: "不是 Git 仓库" })).toHaveCount(0);
  // Another machine's project and branch can be copied, not opened here.
  await open(page, "在另一台 Mac 上");
  await settings(page);
  await expect(card.getByRole("listitem").nth(2)).toHaveText("work-mac");
  await card.getByRole("button", { name: "billing" }).click();
  await expect(page.getByRole("menu", { name: "项目" }).getByRole("menuitem")).toHaveText([sys("拷贝项目路径", "复制项目路径")]);
  await app.close();
});

test("a running session shows what it does, and 打断 stops the turn", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 800 });
  await open(page, "跑很久");
  await expect(titleLine(page, "跑很久")).toHaveText("跑很久");
  const ctl = page.getByRole("region", { name: "这一轮" });
  await expect(ctl).toContainText("Gemini CLI 运行中");
  // A live one: the card is its environment alone; the bar below says what runs.
  await settings(page);
  const card = page.getByRole("complementary", { name: "任务信息" });
  await expect(card).toContainText("Gemini CLI");
  await expect(card).not.toContainText("运行中");
  // Neither its model nor its effort known (the agent tells neither): no context card.
  await expect(page.getByRole("complementary", { name: "上下文" })).toHaveCount(0);
  // It is in the message box itself where there is one (所有者 2026-12-30): a light along its edge, the time, 打断.
  await expect(page.locator(".mbox .composer-edge.on")).toHaveCount(await page.locator(".mbox").count());
  // What it is doing is the running tool call in the conversation, not repeated in the bar.
  await expect(ctl).not.toContainText("sleep 1800");
  await expect(ctl).toContainText(/\d+:\d\d/);
  await expect(page.getByRole("log", { name: "对话" })).toContainText("sleep 1800");
  await expect(page.getByRole("log", { name: "对话" }).getByRole("img", { name: "进行中" })).toBeVisible();
  await snap(page, "session-running");

  await ctl.getByRole("button", { name: /打断/ }).click();
  await expect(page.getByRole("status")).toContainText("已打断「跑很久」");
  await expect(ctl).toHaveCount(0);
  await expect.poll(() => status("跑很久")).not.toBe("running");
  await expect(page.getByRole("log", { name: "对话" })).toContainText("你打断了这一轮。任务还在，bot 再发消息就会接着做。");
  await expect(titleLine(page, "跑很久")).toHaveText("跑很久");
  await expect(page.getByText("这一轮做完了。", { exact: false })).toHaveCount(0);
  // What its command did is not known (工单 #323).
  await expect(page.getByRole("log", { name: "对话" }).getByText("结果未知")).toBeVisible();
  await snap(page, "session-interrupted");
  // Gone on with since: only that it was interrupted.
  await cli("session", "send", fixture.sessions["跑很久"], "--wait", "--message", "say 接着做完了");
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("接着做完了");
  await expect(log.getByText(/^你打断了这一轮。$/)).toBeVisible();
  await app.close();
});

test("a session its agent stops as it starts says the agent interrupted it, not that it failed", async () => {
  const title = "刚开始就打断";
  const id = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", title, "--prompt", "sleep 1800s\nsay 不会说", "-o", "json")).session.session_id;
  await cli("session", "interrupt", id);
  await expect.poll(async () => JSON.parse(await cli("session", "get", id, "-o", "json")).session.status).toBe("idle");
  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    await expect(log).toContainText("bot 打断了这一轮。任务还在，bot 再发消息就会接着做。");
    await expect(log).not.toContainText("出错了");
    await expect(page.getByRole("alert")).toHaveCount(0);
  } finally {
    await app.close();
  }
});

test("tool details stay folded until opened, a failed one and a running one too", async () => {
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "命令失败", "--prompt", "shell ls no-such-file\nshell sleep 1800");
  const { app, page } = await launch();
  await open(page, "命令失败");
  const log = page.getByRole("log", { name: "对话" });
  const step = log.getByRole("button", { name: /运行了 2 条命令/ });
  await expect(step.getByRole("img", { name: "进行中" })).toBeVisible();
  await expect(step).toHaveAttribute("aria-expanded", "false");
  const failed = log.getByRole("button", { name: /^已运行\s*no-such-file/ });
  await expect(failed).toBeHidden();
  // Opened, each command shows; the failed one is red, its output still folded.
  await step.click();
  await expect(failed.locator("..")).toHaveClass(/\berr\b/);
  await expect(failed).toHaveAttribute("aria-expanded", "false");
  await expect(log.getByText("No such file or directory")).toBeHidden();
  await failed.click();
  await expect(failed).toHaveAttribute("aria-expanded", "true");
  await expect(log.getByText("No such file or directory")).toBeVisible();
  await page.getByRole("region", { name: "这一轮" }).getByRole("button", { name: /打断/ }).click();
  await expect(page.getByRole("status")).toContainText("已打断「命令失败」");
  await app.close();
});

test("a session's conversation appears whole as its page opens, not in pieces", async () => {
  const { app, page } = await launch();
  // Each time the conversation changes, how many rows it has.
  await page.evaluate(() => {
    const w = window as unknown as { __rows: number[] };
    w.__rows = [];
    new MutationObserver(() => {
      const n = document.querySelector(".tr")?.childElementCount ?? 0;
      if (n && n !== w.__rows.at(-1)) w.__rows.push(n);
    }).observe(document.body, { subtree: true, childList: true });
  });
  await open(page, "写 hello");
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("改好了");
  await page.waitForTimeout(300);
  const rows = await page.evaluate(() => (window as unknown as { __rows: number[] }).__rows);
  expect(rows, `the conversation's rows as it changed: ${rows}`).toEqual([await log.locator(":scope > *").count()]);
  await app.close();
});

test("an agent's Markdown shows as GitHub shows it, without HTML, images or unsafe links", async () => {
  const reply = [
    "## 结论",
    "见 https://aide.io/p/abc，然后再说。",
    "第二行",
    "",
    "| 项 | 值 |",
    "|---|---|",
    "| 轮 | 1 |",
    "",
    "- 外层",
    "  - 里层",
    "",
    "```go",
    'func main() { fmt.Println("hi") }',
    "```",
    "",
    "```",
    "没写语言",
    "```",
    "",
    "~~旧的~~ [危险](javascript:alert(1)) ![图](https://example.com/a.png) <b>原样</b>",
  ].join("\\n");
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "排版", "--prompt", `say ${reply}`, "--wait");
  const { app, page } = await launch();
  await open(page, "排版");
  const md = page.getByRole("log", { name: "对话" }).locator(".md");
  await expect(md.getByRole("heading", { name: "结论" })).toBeVisible();
  // A bare link ends where the Chinese starts; a single newline breaks the line.
  await expect(md.getByRole("link")).toHaveCount(1);
  await expect(md.getByRole("link")).toHaveText("https://aide.io/p/abc");
  await expect(md.getByRole("link")).toHaveAttribute("href", "https://aide.io/p/abc");
  await expect(md.locator("p", { hasText: "然后再说" }).locator("br")).toHaveCount(1);
  await expect(md.getByRole("table")).toBeVisible();
  await expect(md.getByRole("columnheader", { name: "值" })).toBeVisible();
  await expect(md.getByRole("cell", { name: "1", exact: true })).toBeVisible();
  await expect(md.locator("li li")).toHaveText("里层");
  await expect(md.locator("del")).toHaveText("旧的");
  // A block that names its language is coloured, light or dark with the app; one that doesn't stays plain.
  // Each has a bar with its language and Copy.
  const go = md.locator("pre code").first();
  await expect(go).toHaveText('func main() { fmt.Println("hi") }');
  const bar = md.locator(".cblock").first().locator(".cb-h");
  await expect(bar.locator(".cb-lang")).toHaveText("go");
  await bar.getByRole("button", { name: sys("拷贝", "复制") }).click();
  await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toBe('func main() { fmt.Println("hi") }');
  await expect(go.locator(".hl")).toBeVisible();
  expect(await go.locator(".hl span span").evaluateAll((els) => new Set(els.map((el) => getComputedStyle(el).color)).size)).toBeGreaterThan(2);
  const themed = await go.getByText("func", { exact: true }).evaluate((el) => {
    const probe = document.createElement("span");
    probe.style.color = getComputedStyle(el).getPropertyValue(matchMedia("(prefers-color-scheme: dark)").matches ? "--shiki-dark" : "--shiki-light");
    document.body.append(probe);
    const want = getComputedStyle(probe).color;
    probe.remove();
    return getComputedStyle(el).color === want;
  });
  expect(themed).toBe(true);
  await expect(md.locator("pre code").nth(1)).toHaveText("没写语言");
  await expect(md.locator("pre code").nth(1).locator(".hl")).toHaveCount(0);
  // Not a link, no image loaded, and HTML stays text.
  await expect(md).toContainText("危险");
  await expect(md.locator("img")).toHaveCount(0);
  await expect(md).toContainText("图");
  await expect(md).toContainText("<b>原样</b>");
  // The agent's words are 14 on 1.625 (工单 #109 / #107 Fluent), in the system's face; code in the system's monospace
  // (SF Mono). No face is bundled (工单 #291 #33: Google Sans Flex/Code were never in a font stack).
  expect(await md.evaluate((el) => [getComputedStyle(el).fontSize, getComputedStyle(el).lineHeight])).toEqual(["14px", "22.75px"]);
  expect(await md.evaluate((el) => getComputedStyle(el).fontFamily)).toMatch(/"Segoe UI Variable".*"Segoe UI"/);
  expect(await md.locator("pre code").first().evaluate((el) => getComputedStyle(el).fontFamily)).toMatch(/"Cascadia Mono".*"SF Mono"/);
  await snap(page, "session-markdown");
  await app.close();
});

test("formulas, diagrams, callouts, folds, footnotes and tables show as the reply means them", async () => {
  const reply = [
    "公式 \\(x_i^2 + \\frac{a}{b}\\)，金额 $100 和 $200 保持原文。颜色 `#1F6BFF`。",
    "",
    "$$",
    "E = mc^2",
    "$$",
    "",
    "> [!NOTE]",
    "> 这是提示。",
    "",
    ':::details{title="展开计算说明"}',
    "折叠起来的内容。",
    ":::",
    "",
    "引用一处来源[^1]。",
    "",
    "[^1]: 来源说明",
    "",
    "| 指标 | 本期 | 上期 |",
    "|:---|---:|---:|",
    "| 收入 | 123.45 | 98.76 |",
    "",
    "```mermaid",
    "flowchart LR",
    ' A["读取 profiles/<id><br/>本机"] <--> B{检查}',
    " B --> C[报告]",
    "```",
    "",
    "```sh",
    "echo ​hi",
    "```",
  ].join("\\n");
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "富文本", "--prompt", `say ${reply}`, "--wait");
  const { app, page } = await launch();
  await open(page, "富文本");
  const md = page.getByRole("log", { name: "对话" }).locator(".md");
  // Formulas render (a subscript smaller than its base); prices stay words.
  await expect(md.locator(".katex")).toHaveCount(2);
  await expect(md.locator(".katex-display")).toHaveCount(1);
  await expect(md).toContainText("$100 和 $200");
  const [sub, base] = await md.locator(".katex").first().evaluate((k) => [parseFloat(getComputedStyle(k.querySelector(".msupsub .mord")!).fontSize), parseFloat(getComputedStyle(k).fontSize)]);
  expect(sub).toBeLessThan(base * 0.8);
  await expect(md.locator("code .md-color")).toHaveCount(1);
  await expect(md.locator(".md-callout[data-kind=note]")).toContainText("这是提示。");
  // A fold opens and shuts.
  const fold = md.locator("details.md-details");
  await expect(fold.locator("summary")).toHaveText("展开计算说明");
  await expect(fold.getByText("折叠起来的内容。")).toBeHidden();
  await fold.locator("summary").click();
  await expect(fold.getByText("折叠起来的内容。")).toBeVisible();
  // A footnote's mark goes to its note.
  await md.locator("[data-footnote-ref]").click();
  expect(await page.evaluate(() => document.activeElement?.closest(".footnotes") !== null)).toBe(true);
  // A diagram draws as a picture (its <id> placeholders and <br/> breaks kept, 工单 #143), its unescaped source a click away.
  const diagram = md.locator(".md-diagram");
  await expect.poll(() => diagram.locator(".md-diagram-svg").evaluate((el) => !!el.shadowRoot?.querySelector("svg")), { timeout: 20_000 }).toBe(true);
  expect(await diagram.locator(".md-diagram-svg").evaluate((el) => el.shadowRoot?.textContent ?? "")).toContain("profiles/<id>");
  await diagram.getByRole("button", { name: "源码" }).click();
  await expect(diagram.locator(".cblock code")).toContainText("profiles/<id>");
  await expect(diagram.locator(".cblock code")).not.toContainText("#lt;");
  await diagram.getByRole("button", { name: "图形" }).click();
  await expect(diagram.locator(".md-diagram-svg")).toBeVisible();
  // A table's tools show under the pointer: Copy gives a sheet tabs, Expand shows it large until Escape.
  const table = md.locator(".md-table");
  const tools = table.locator(".md-table-tools");
  await expect.poll(() => shownOpacity(tools)).toBe("0");
  await table.locator("table").hover();
  await expect.poll(() => shownOpacity(tools)).toBe("1");
  await tools.getByRole("button", { name: sys("拷贝表格", "复制表格") }).click();
  // Windows' clipboard ends its lines with CRLF.
  await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText()).then((text) => text.replace(/\r\n/g, "\n"))).toBe("指标\t本期\t上期\n收入\t123.45\t98.76");
  await tools.getByRole("button", { name: "展开" }).click();
  await expect(page.locator("dialog[open]")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog[open]")).toHaveCount(0);
  // A shell's block holding a character that does not show says so.
  const sh = md.locator(".cblock").filter({ hasText: "echo" });
  await expect(sh.locator(".cb-lang")).toHaveText("sh");
  await expect(sh.locator(".cb-warn")).toHaveText("含隐藏字符");
  await snap(page, "session-markdown-rich");
  await app.close();
});

test("a reply shows as the agent writes it, never as raw Markdown, and stays when the turn is interrupted", async () => {
  // Bold text and a table header long enough to stay open over several 100 ms updates.
  const reply = ["## 计划", "先看 **这一段很长很长的加粗文字会跨过好几次刷新** 的文件。", "", "| 文件名称写得很长很长 | 改动说明也写得很长很长 |", "|---|---|", "| a.go | 新增 |", "", "```go", "func main() {}", "```", "", "最后一段说明。"].join("\\n");
  // The reply streams in a second turn, sent once the page is open, so the page sees it grow however slow the machine.
  const streaming = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "流式", "--prompt", "say 准备好了", "--wait", "-o", "json"));
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "流式打断", "--prompt", "stream 被打断的回复写到一半\nsleep 1800s");
  const { app, page } = await launch();
  // Every state of the agent's words while the reply grows (the prompt shows it raw), checked for Markdown that shows raw,
  // and whether one showed part of it only.
  await page.evaluate(() => {
    const w = window as unknown as { __raw: string[]; __part: boolean };
    w.__raw = [];
    w.__part = false;
    new MutationObserver(() => {
      const text = [...document.querySelectorAll("[role=log] .am")].map((el) => (el as HTMLElement).innerText).join("\n");
      if (/\||\*\*|```/.test(text)) w.__raw.push(text);
      if (text.includes("计划") && !text.includes("最后一段说明")) w.__part = true;
    }).observe(document.body, { subtree: true, childList: true, characterData: true });
  });
  await open(page, "流式");
  const log = page.getByRole("log", { name: "对话" });
  const agent = log.locator(".am");
  const ctl = page.getByRole("region", { name: "这一轮" });
  await expect(agent.locator(".md")).toHaveText("准备好了");
  await cli("session", "send", streaming.session.session_id, "--message", `stream ${reply}\nsleep 4s`);
  // Part of the reply shows while the turn runs, then all of it, still running.
  await expect(agent.last()).toContainText("最后一段说明");
  expect(await page.evaluate(() => (window as unknown as { __part: boolean }).__part)).toBe(true);
  await expect(ctl).toBeVisible();
  await expect(log.getByRole("table")).toBeVisible();
  await expect(log.locator("pre code")).toHaveText("func main() {}");
  await log.locator(".cblock").evaluate((el) => ((el as unknown as { __kept: boolean }).__kept = true));
  await snap(page, "session-streaming");
  // The stored message replaces it when the turn ends: the same, not a second one, and its code block not drawn anew.
  await expect(ctl).toHaveCount(0);
  await expect(agent).toHaveCount(2);
  expect(await log.locator(".cblock").evaluate((el) => (el as unknown as { __kept?: boolean }).__kept === true)).toBe(true);
  await expect(agent.last().locator("strong")).toHaveText("这一段很长很长的加粗文字会跨过好几次刷新");
  expect(await page.evaluate(() => (window as unknown as { __raw: string[] }).__raw)).toEqual([]);

  // Interrupted mid-reply: what was shown stays, as a message like any other.
  await open(page, "流式打断");
  await expect(agent).toHaveText("被打断的回复写到一半");
  await page.getByRole("region", { name: "这一轮" }).getByRole("button", { name: /打断/ }).click();
  await expect(log).toContainText("你打断了这一轮");
  // A stored message (only those have a copy button), after the turn's end.
  await expect(agent.locator(".md")).toHaveText("被打断的回复写到一半");
  await expect(agent.locator(".msg-act")).toHaveCount(1);
  await app.close();
});

test("a message an agent writes to the session shows as a card that says who wrote it", async () => {
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", "消息", "--prompt", "say 好", "--wait", "-o", "json"));
  await cli("message", "send", "--to", started.session.session_id, "--message", "say 收到", "--wait");
  const { app, page } = await launch();
  await open(page, "消息");
  const card = page.getByRole("log", { name: "对话" }).locator(".msg.in");
  await expect(card).toContainText(/来自 .+ 的消息/);
  await expect(card).toContainText("say 收到");
  await snap(page, "session-message");
  await app.close();
});

test("a conversation on a machine gone offline says why: one read before shows with a line under it, one never read says so instead of a blank page", async () => {
  test.skip(onWindows, "it stops the other machine by its process group");
  const { app, page } = await launch();
  await open(page, "在另一台 Mac 上");
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText("在那边");
  await open(page, "写 hello");
  process.kill(-fixture.otherMac, "SIGTERM");
  // Read before: what was read shows, and a line says it is what was last read.
  await open(page, "在另一台 Mac 上");
  await expect(log).toContainText("在那边");
  await expect(page.getByText("work-mac 离线了，这里是上次读到的内容。", { exact: true })).toBeVisible({ timeout: 60_000 });
  await snap(page, "session-machine-offline-kept");
  // Never read: the page says why it is empty, not a blank page or a wait for good.
  await open(page, "也在另一台 Mac 上");
  await expect(page.getByText("work-mac 离线了", { exact: true })).toBeVisible();
  await expect(page.getByText(/^这个任务的内容保存在那台机器上，连上后会自动显示。.*还在线。$/)).toBeVisible();
  await snap(page, "session-machine-offline");
  // The overview says it as the iPhone does: offline, when it was last seen, no raw error.
  await navTo(page, /^概览/);
  const warn = page.locator(".ov-warn");
  await expect(warn).toContainText("work-mac 离线了，它上面的任务暂时看不到");
  await expect(warn).toContainText("还在线 · 连上后会自动补上");
  await app.close();
});

// 工单 #156 / #158: a picture a reply shows (a file on the machine) is drawn where the reply writes it, the same one a
// second time only as a chip; its turn keeps it, so it still opens once the file is gone, large over a blurred page.
test("a picture a reply shows is drawn in it once, kept by its turn, and opens large", async () => {
  const pngB64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const title = "回复里的截图";
  const tmpVar = onWindows ? "TEMP" : "TMPDIR";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", title, "--prompt", `env ${tmpVar}`, "-o", "json"));
  const id = started.session.session_id;
  let sessionTmp = "";
  await expect.poll(async () => {
    const s = JSON.parse(await cli("session", "get", id, "-o", "json")).session;
    if (s.status !== "idle") return false;
    const m = /^env:\s*(?:TEMP|TMPDIR)=(.+)$/.exec((s.result ?? "").trim());
    if (!m) return false;
    sessionTmp = m[1].trim();
    return sessionTmp.length > 0;
  }).toBe(true);
  const shotFile = path.join(sessionTmp, "screen.png");
  const shot = shotFile.split(path.sep).join("/");
  fs.writeFileSync(shotFile, Buffer.from(pngB64, "base64"));
  await cli("session", "send", id, "--message", `say 截图在这 ![界面](${shot}) 再看一次 ![同一张](${shot}) 网上的 ![外链](https://example.com/x.png)`);
  await expect.poll(async () => {
    const s = JSON.parse(await cli("session", "get", id, "-o", "json")).session;
    return s.status === "idle" && (s.result ?? "").includes("截图在这");
  }).toBe(true);
  fs.rmSync(shotFile, { force: true });
  const { app, page } = await launch();
  try {
    await open(page, title);
    const log = page.getByRole("log", { name: "对话" });
    await expect(log.locator(".rp-img img")).toHaveCount(1);
    await expect(log.locator(".rp-chip")).toHaveText("同一张");
    await expect(log).toContainText("外链");
    await expect(log.locator("img[src^='http']")).toHaveCount(0);
    await log.getByRole("button", { name: "打开 界面" }).click();
    const box = page.getByRole("dialog", { name: "screen.png" });
    await expect(box).toBeVisible();
    await expect(box).toContainText("1×1");
    await page.keyboard.press("Escape");
    await expect(box).toHaveCount(0);
  } finally {
    await app.close();
  }
});
