import { expect, test, type Locator, type Page } from "@playwright/test";
import { fixture, launch, sessionList, snap } from "./app";

// A session's changes and the owner's line notes on them (工单 #188): the 改动 view lists the files the session's
// turns changed, each opened to its lines; a note goes on a line; 发给 agent sends every open note to the session as
// one message; the notes stay, follow their lines as the agent revises, and go stale (kept) when their line is gone.

/** Adds a note on the line of the file that reads `text`. */
async function note(page: Page, changes: Locator, file: string, text: string, body: string, shot?: string) {
  const line = changes.getByRole("group", { name: file }).locator(".chg-l").filter({ hasText: text }).first();
  await line.hover();
  await line.getByRole("button", { name: /^给第 \d+ 行加批注$/ }).click();
  await changes.getByRole("textbox", { name: "批注" }).fill(body);
  if (shot) await snap(page, shot);
  await changes.getByRole("button", { name: "保存", exact: true }).click();
}

async function openChanges(page: Page): Promise<Locator> {
  await page.getByRole("button", { name: /^改动/ }).click();
  return page.getByRole("region", { name: "改动" });
}

test("notes on two lines go to the agent as one message, stay, and follow their lines through a revision", async () => {
  // The owner's own session (diffNotesWorld): its first turn added src/app.js and changed README.md.
  const title = "批注改动";
  expect(fixture.sessions[title]).toBeTruthy();
  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    // The turn's end says what it came to, and a click shows that turn's changes alone (工单 #325).
    const foot = page.getByRole("log", { name: "对话" }).getByRole("button", { name: /^用时 \d+ 秒.*改了 2 个文件/ });
    await expect(foot).toHaveCount(1);
    await snap(page, "325-turn-foot");
    await foot.click();
    const view = page.getByRole("region", { name: "改动" });
    await expect(view.getByRole("button", { name: "选择轮次变更" })).toHaveText("第 1 轮（2 个文件）");
    await expect(view.getByRole("group", { name: "src/app.js" })).toBeVisible();
    await page.getByRole("button", { name: /^改动/ }).click();
    await expect(view).toBeHidden();
    // Opened by itself the view is of every turn again.
    const changes = await openChanges(page);
    await expect(changes).toContainText("2 个文件");
    await expect(changes.getByRole("group", { name: "src/app.js" })).toContainText("新文件");
    await expect(changes.getByRole("group", { name: "README.md" })).toContainText("更多说明");
    // Its head on one line (工单 #270 §6): the turns in the app's own small picker, each with the files it changed.
    const bar = changes.locator(".chg-bar");
    expect((await bar.locator("b").boundingBox())!.height).toBeLessThan(24);
    expect((await bar.getByText("2 个文件").boundingBox())!.height).toBeLessThan(24);
    await expect(bar.locator("select")).toHaveCount(0);
    const turns = bar.getByRole("button", { name: "选择轮次变更" });
    await expect(turns).toHaveText("全部轮次");
    await turns.click();
    await expect(page.getByRole("menu", { name: "选择轮次变更" }).getByRole("menuitemradio")).toHaveText(["全部轮次", "第 1 轮（2 个文件）"]);
    await turns.click();
    await expect(page.getByRole("menu", { name: "选择轮次变更" })).toBeHidden();
    await expect(changes.locator(".chg-hint")).toHaveCount(0);

    await note(page, changes, "src/app.js", "const b = 2;", "改成从配置读取");
    await note(page, changes, "README.md", "更多说明", "写具体一点：\n说明怎么启动", "188-note-editor");
    await expect(changes.getByRole("note")).toHaveCount(2);
    await expect(changes.getByRole("note", { name: "第 2 行的批注" })).toContainText("改成从配置读取");
    await snap(page, "188-changes-notes");

    // Sent: one message to the session with both places, each line quoted with its note; the notes stay open.
    await changes.getByRole("button", { name: "发给 Agent 2" }).click();
    await expect(page.getByText("已把 2 条批注作为一条消息发给 Agent")).toBeVisible();
    await expect(changes.getByRole("button", { name: "发给 Agent 2" })).toBeVisible();
    await page.getByRole("button", { name: /^改动/ }).click();
    await expect(changes).toBeHidden();
    const log = page.getByRole("log", { name: "对话" });
    const sent = log.locator(".um").filter({ hasText: "src/app.js:2（新）" });
    await expect(sent).toHaveCount(1);
    await expect(sent).toContainText("我在你的改动上留了 2 条逐行批注");
    for (const part of ["src/app.js:2（新）", "> const b = 2;", "改成从配置读取", "README.md:3（新）", "> 更多说明", "写具体一点：", "说明怎么启动"])
      await expect(sent).toContainText(part);
    expect(await sent.innerText()).toContain("- src/app.js:2（新）\n  > const b = 2;\n  改成从配置读取");
    await expect(log.locator(".um").filter({ hasText: "README.md:3（新）" })).toHaveCount(1);

    // The agent revises, asked from the message box under the conversation: a line above the first note's moves it
    // down; the second's line is gone, so it goes stale.
    const composer = page.getByRole("textbox", { name: "发给 Claude Code 的消息" });
    await composer.fill("write src/app.js // 配置\\nconst a = 1;\\nconst b = 2;\\nconst c = 3;\nwrite README.md # demo\\n\\n启动：pnpm dev");
    await composer.press("Enter");
    await expect(log.locator(".um").filter({ hasText: "启动：pnpm dev" })).toHaveCount(1);
    await openChanges(page);
    await expect(changes.getByRole("group", { name: "src/app.js" }).getByRole("note", { name: "第 3 行的批注" })).toContainText("改成从配置读取");
    const stale = changes.getByRole("group", { name: "已过期的批注" });
    await expect(stale.getByRole("note")).toContainText("说明怎么启动");
    await expect(stale).toContainText("README.md:3（新，这一行已不在最新的改动里）");
    await snap(page, "188-changes-revised");

    // Resolving one folds it and leaves one to send.
    await stale.getByRole("button", { name: "已解决" }).click();
    await expect(changes.getByRole("button", { name: "发给 Agent 1" })).toBeVisible();
    await expect(stale.getByRole("button", { name: "已解决", pressed: true })).toBeVisible();
    await snap(page, "188-changes-resolved");

    // Notes are kept on this computer: back from the conversation, they are still there.
    await page.getByRole("button", { name: /^改动/ }).click();
    await expect(changes).toBeHidden();
    await openChanges(page);
    await expect(changes.getByRole("note")).toHaveCount(2);

    // A note being edited as the diff is read again (工单 #297 #16): its line moves (here, the first turn's changes
    // alone, where it is line 2), and what was typed and not yet saved is still in the editor.
    const appJs = changes.getByRole("group", { name: "src/app.js" });
    await appJs.getByRole("note", { name: "第 3 行的批注" }).getByRole("button", { name: "编辑批注" }).click();
    await changes.getByRole("textbox", { name: "批注" }).fill("改成从环境变量读取");
    await turns.click();
    await page.getByRole("menu", { name: "选择轮次变更" }).getByRole("menuitemradio", { name: /^第 1 轮/ }).click();
    await expect(turns).toHaveText(/^第 1 轮/);
    await expect(changes.getByRole("textbox", { name: "批注" })).toHaveValue("改成从环境变量读取");
    await changes.getByRole("button", { name: "保存", exact: true }).click();
    await expect(appJs.getByRole("note", { name: "第 2 行的批注" })).toContainText("改成从环境变量读取");
  } finally {
    await app.close();
  }
});

test("an in-place session shows its repository's changes since it began, wherever that is, or says why there are none (工单 #314)", async () => {
  const { app, page } = await launch();
  try {
    const list = await sessionList(page);
    await list.getByText("就地", { exact: true }).click();
    const changes = await openChanges(page);
    await expect(changes.locator(".chg-repo")).toContainText("从任务开始以来的全部改动");
    await expect(changes).toContainText("从任务开始到现在，这个仓库没有改动。");
    // Not the owner's (started from the CLI): why, one grey line under the head, not squeezed beside its buttons (工单 #270 §6).
    await expect(changes.locator(".chg-hint").first()).toHaveText("这个任务不是你开的，不能从这里给它发消息。");
    await expect(changes.locator(".chg-bar")).not.toContainText("这个任务不是你开的");
    await expect(changes.getByRole("button", { name: "发给 Agent 0" })).toBeDisabled();

    // The project's folder is no repository: the one the session works in, elsewhere, is shown and named.
    await list.getByText("仓库在外面", { exact: true }).click();
    await openChanges(page);
    await expect(changes.getByRole("group", { name: "plc.txt" })).toContainText("two");
    await expect(changes.locator(".chg-repo")).toContainText(/这里是仓库 (\/|[A-Za-z]:\\)/);
    await snap(page, "314-changes-elsewhere");

    await list.getByText("没有仓库", { exact: true }).click();
    await openChanges(page);
    await expect(changes.getByRole("alert")).toContainText("不是 git 仓库，这个会话也没在别的 git 仓库里干活");
    await snap(page, "314-changes-no-repository");
  } finally {
    await app.close();
  }
});
