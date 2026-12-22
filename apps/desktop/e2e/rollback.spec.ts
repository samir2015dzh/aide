import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { cli, fixture, launch, sessionList, snap } from "./app";

// Rolling a session back from its page: each turn's prompt rolls back to before it, after a warning that every
// message and change from that turn on is discarded; the conversation keeps the discarded turns with a note.

test("a turn's prompt rolls the session back to before it, once the warning is confirmed", async () => {
  const title = "回滚三轮";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", "write a.txt one\nsay 第一轮", "--wait", "-o", "json"));
  const id = started.session.session_id;
  await cli("session", "send", id, "--wait", "--message", "write b.txt two\nsay 第二轮");
  await cli("session", "send", id, "--wait", "--message", "write c.txt three\nsay 第三轮");
  const get = async () => JSON.parse(await cli("session", "get", id, "-o", "json")).session;

  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    const prompt = log.locator(".um").filter({ hasText: "write b.txt two" });
    await prompt.hover();
    await prompt.getByRole("button", { name: "回滚到这条消息之前" }).click();

    // The warning says what goes; cancelling leaves the session as it was.
    const sheet = page.getByRole("dialog");
    await expect(sheet).toContainText("回滚到第 2 轮之前？");
    await expect(sheet).toContainText("会丢弃第 2 轮起其后轮次的对话与改动（第 2–3 轮）");
    await sheet.getByRole("button", { name: "取消" }).click();
    expect((await get()).turns).toBe(3);

    await prompt.hover();
    await prompt.getByRole("button", { name: "回滚到这条消息之前" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "回滚", exact: true }).click();
    await expect(log).toContainText("已回滚到第 1 轮：上面第 2–3 轮已丢弃。");
    const s = await get();
    expect(s.turns).toBe(1);
    expect(s.status).toBe("idle");
    // The discarded turns stay in the conversation, but are no checkpoints any more; the first still is.
    await expect(log).toContainText("第三轮");
    await prompt.hover();
    await expect(prompt.getByRole("button", { name: "回滚到这条消息之前" })).toHaveCount(0);
    const first = log.locator(".um").filter({ hasText: "write a.txt one" });
    await first.hover();
    await expect(first.getByRole("button", { name: "回滚到这条消息之前" })).toBeVisible();

    const worktree = JSON.parse(await cli("session", "events", id, "-o", "json", "--limit", "500")).events
      .filter((e: { type: string }) => e.type === "rolled_back");
    expect(worktree).toHaveLength(1);
    expect(worktree[0]).toMatchObject({ to_turn: 1, last_turn: 3 });
    // The session goes on from there.
    await cli("session", "send", id, "--wait", "--message", "say 接着做");
    await expect(log).toContainText("接着做");
    expect((await get()).turns).toBe(2);
  } finally {
    await app.close();
  }
});

// Forking from a turn's prompt (工单 #182): a new task of the owner's from where the turn before it left the work, its
// first message that prompt, edited; the session forked from is not changed. Rolled back, a session's message box
// holds the prompt of the first turn discarded, to edit and send again.
test("a turn's prompt forks a new task from before it; a rollback puts its prompt back in the message box", async () => {
  const title = "分叉三轮";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", "write a.txt one\nsay 第一轮", "--wait", "-o", "json"));
  const id = started.session.session_id;
  await cli("session", "send", id, "--wait", "--message", "write b.txt two\nsay 第二轮");
  await cli("session", "send", id, "--wait", "--message", "write c.txt three\nsay 第三轮");
  const get = async () => JSON.parse(await cli("session", "get", id, "-o", "json")).session;

  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    const prompt = log.locator(".um").filter({ hasText: "write b.txt two" });
    await prompt.hover();
    await prompt.getByRole("button", { name: "从这里分叉" }).click();
    const sheet = page.getByRole("dialog");
    await expect(sheet).toContainText("从第 1 轮结束时分叉出新任务？");
    const box = sheet.getByRole("textbox", { name: "新任务的第一条消息" });
    await expect(box).toHaveValue("write b.txt two\nsay 第二轮");
    await box.fill("write d.txt four\nsay 分叉了");
    await sheet.getByRole("button", { name: "分叉", exact: true }).click();

    // The new task opens, the owner's: its first turn runs on from turn 1's work.
    await expect(sheet).toBeHidden();
    await expect(page.getByRole("heading", { name: "write d.txt four" })).toBeVisible();
    const forked = page.getByRole("log", { name: "对话" });
    await expect(forked).toContainText("分叉了");
    await expect(forked).not.toContainText("第三轮");
    const s = await get();
    expect(s.turns).toBe(3);
    expect(s.status).toBe("idle");

    // It goes on from its message box; rolled back to before its second turn, the box holds that turn's message.
    const composer = page.getByRole("textbox", { name: "发给 Claude Code 的消息" });
    await composer.fill("say 第二步");
    await composer.press("Enter");
    await expect(forked).toContainText("第二步");
    await expect(page.getByText("这一轮已完成。在下面再发一条消息即可在这个任务里继续。")).toBeVisible();
    const second = forked.locator(".um").filter({ hasText: "say 第二步" });
    await second.hover();
    await second.getByRole("button", { name: "回滚到这条消息之前" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "回滚", exact: true }).click();
    await expect(forked).toContainText("已回滚到第 1 轮");
    await expect(composer).toHaveValue("say 第二步");

    // Not over what is being written there (所有者 2026-12-22): that stays.
    await composer.press("Enter");
    await expect(forked.locator(".um").filter({ hasText: "say 第二步" })).toHaveCount(2);
    await expect(page.getByText("这一轮已完成。在下面再发一条消息即可在这个任务里继续。")).toBeVisible();
    await composer.fill("写了一半的草稿");
    const again = forked.locator(".um").filter({ hasText: "say 第二步" }).last();
    await again.hover();
    await again.getByRole("button", { name: "回滚到这条消息之前" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "回滚", exact: true }).click();
    await expect(forked.getByText("已回滚到第 1 轮")).toHaveCount(2);
    await expect(composer).toHaveValue("写了一半的草稿");
  } finally {
    await app.close();
  }
});

// The preview in the confirmation (工单 #310): what the rollback does to the worktree's files as they are, the new ones
// no snapshot holds kept and listed apart, their deletion a switch that is off; files changed after it stop the
// rollback and show a new preview.
test("a rollback shows which files change first, keeps new files no snapshot holds, and looks again when they change", async () => {
  const title = "回滚预览";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", "write 方案.md 一\nwrite 占位.txt 一\nsay 第一轮", "--wait", "-o", "json"));
  const id = started.session.session_id;
  await cli("session", "send", id, "--wait", "--message", "write 方案.md 二\nwrite src/新页面.tsx two\nsay 第二轮");
  const wt = (name: string) => path.join(fixture.worktrees!, id, name);
  const write = (name: string, text: string) => {
    fs.mkdirSync(path.dirname(wt(name)), { recursive: true });
    fs.writeFileSync(wt(name), text);
  };
  write("方案.md", "二，又手改了\n");
  write("没做完/半成品.ts", "half\n");
  write("笔记 1.txt", "mine\n");

  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    const open = async () => {
      const prompt = log.locator(".um").filter({ hasText: "第二轮" });
      await prompt.hover();
      await prompt.getByRole("button", { name: "回滚到这条消息之前" }).click();
    };
    await open();
    const sheet = page.getByRole("dialog");
    const changed = sheet.getByRole("region", { name: "会变的文件（2 个）" });
    await expect(changed.getByRole("listitem")).toHaveText(["src/新页面.tsx删除", "方案.md改动会丢改回"]);
    await expect(changed).toContainText("其中 1 个有没提交过的改动，回滚后找不回来。");
    const fresh = sheet.getByRole("region", { name: "快照里没有的新文件（2 个）" });
    await expect(fresh.getByRole("listitem")).toHaveText(["没做完/半成品.ts", "笔记 1.txt"]);
    await expect(fresh).toContainText("会留在工作区里");
    const del = sheet.getByRole("switch", { name: "把这 2 个文件也删掉" });
    await expect(del).toHaveAttribute("aria-checked", "false");
    const go = sheet.getByRole("button", { name: "回滚", exact: true });
    await expect(go).toBeEnabled();
    await snap(page, "310-preview");
    await del.click();
    await expect(fresh).toContainText("会一起删掉，删了找不回来。");
    await snap(page, "310-delete-new");

    // A file changes under the open preview: nothing is rolled back, the new preview shows, its switch off again.
    write("笔记 1.txt", "mine, more\n");
    write("占位.txt", "改了\n");
    await go.click();
    await expect(sheet.getByRole("status")).toContainText("工作区里的文件又变了，所以还没有回滚");
    await expect(sheet.getByRole("region", { name: "会变的文件（3 个）" })).toContainText("占位.txt");
    await expect(del).toHaveAttribute("aria-checked", "false");
    expect(fs.readFileSync(wt("方案.md"), "utf8")).toBe("二，又手改了\n");
    await snap(page, "310-stale");

    await go.click();
    await expect(sheet).toBeHidden();
    await expect(log).toContainText("已回滚到第 1 轮");
    expect(fs.readFileSync(wt("方案.md"), "utf8").trim()).toBe("一");
    expect(fs.existsSync(wt("src"))).toBe(false);
    expect(fs.readFileSync(wt("没做完/半成品.ts"), "utf8")).toBe("half\n");
    expect(fs.readFileSync(wt("笔记 1.txt"), "utf8")).toBe("mine, more\n");
  } finally {
    await app.close();
  }
});

// A new file where the target has one cannot be kept (工单 #310): the button waits until it is moved, or its deletion
// is asked for.
test("a new file in the way of the rollback holds it until it is moved or deleted by choice", async () => {
  const title = "占着位置";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", "write 要恢复.txt 一\nsay 第一轮", "--wait", "-o", "json"));
  const id = started.session.session_id;
  await cli("session", "send", id, "--wait", "--message", "say 第二轮");
  const file = path.join(fixture.worktrees!, id, "要恢复.txt");
  fs.rmSync(file);
  await cli("session", "send", id, "--wait", "--message", "write 别的.txt x\nsay 第三轮");
  fs.writeFileSync(file, "手写的\n");

  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    const prompt = log.locator(".um").filter({ hasText: "第二轮" });
    await prompt.hover();
    await prompt.getByRole("button", { name: "回滚到这条消息之前" }).click();
    const sheet = page.getByRole("dialog");
    const go = sheet.getByRole("button", { name: "回滚", exact: true });
    await expect(sheet).toContainText("有 1 个文件占着要恢复的文件的位置");
    await expect(go).toBeDisabled();
    await expect(sheet).not.toContainText("会留在工作区里");
    await snap(page, "310-in-the-way");
    // Moved away, looked at again: nothing holds it.
    fs.renameSync(file, `${file}.bak`);
    await sheet.getByRole("button", { name: "重新查看" }).click();
    await expect(sheet.getByRole("region", { name: "快照里没有的新文件（1 个）" })).toContainText("要恢复.txt.bak");
    await expect(go).toBeEnabled();
    // Back in the way, and asked again while the sheet is still going: it looks again, not at what it had. The owner
    // has it deleted.
    fs.renameSync(`${file}.bak`, file);
    const again = await prompt.getByRole("button", { name: "回滚到这条消息之前" }).elementHandle();
    await sheet.getByRole("button", { name: "取消" }).evaluate(async (cancel: HTMLElement, again) => {
      cancel.click();
      while (!document.querySelector(".sheet.leaving")) await new Promise(requestAnimationFrame);
      (again as HTMLElement).click();
    }, again);
    await expect(go).toBeDisabled();
    await sheet.getByRole("switch", { name: "把这 1 个文件也删掉" }).click();
    await go.click();
    await expect(log).toContainText("已回滚到第 1 轮");
    expect(fs.readFileSync(file, "utf8").trim()).toBe("一");
  } finally {
    await app.close();
  }
});

// The preview not there: an error is said in the sheet, with a way to try again; a machine older than previews says
// what its rollback does, and still rolls back (docs/version-skew.md).
test("a preview that fails can be tried again, and an older machine rolls back without one", async () => {
  const title = "没有预览";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", "say 第一轮", "--wait", "-o", "json"));
  const id = started.session.session_id;
  await cli("session", "send", id, "--wait", "--message", "say 第二轮");
  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    await page.evaluate(() => {
      const w = window as unknown as { previewFails: "" | "network" | "old" | "slow" };
      const real = window.fetch;
      w.previewFails = "network";
      window.fetch = async (input, init) => {
        const url = input instanceof Request ? input.url : String(input);
        if (!url.endsWith("/PreviewSessionRollback") || !w.previewFails) return real(input, init);
        if (w.previewFails === "network") throw new TypeError("Failed to fetch");
        if (w.previewFails === "slow") await new Promise((r) => setTimeout(r, 2000));
        return new Response("404 page not found", { status: 404 });
      };
    });
    const log = page.getByRole("log", { name: "对话" });
    const prompt = log.locator(".um").filter({ hasText: "第二轮" });
    await prompt.hover();
    await prompt.getByRole("button", { name: "回滚到这条消息之前" }).click();
    const sheet = page.getByRole("dialog");
    await expect(sheet.getByRole("alert")).toBeVisible();
    await expect(sheet.getByRole("button", { name: "回滚", exact: true })).toHaveCount(0);
    await snap(page, "310-error");
    await page.evaluate(() => void ((window as unknown as { previewFails: string }).previewFails = "slow"));
    await sheet.getByRole("button", { name: "重试" }).click();
    await expect(sheet.getByRole("status")).toContainText("正在查看工作区里哪些文件会变");
    await expect(sheet.getByRole("button", { name: "回滚", exact: true })).toBeDisabled();
    await snap(page, "310-loading");
    await expect(sheet).toContainText("Aide 版本较旧，看不到哪些文件会变");
    await snap(page, "310-old-machine");
    await sheet.getByRole("button", { name: "回滚", exact: true }).click();
    await expect(log).toContainText("已回滚到第 1 轮");
  } finally {
    await app.close();
  }
});

test("an in-place session's prompts offer no rollback or fork: it has no snapshots", async () => {
  const id = fixture.sessions["就地"];
  await cli("session", "send", id, "--wait", "--message", "say 再来");
  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByText("就地", { exact: true }).click();
    const log = page.getByRole("log", { name: "对话" });
    await expect(log).toContainText("再来");
    for (const bubble of await log.locator(".um").all()) {
      await bubble.hover();
      await expect(bubble.getByRole("button", { name: "回滚到这条消息之前" })).toHaveCount(0);
      await expect(bubble.getByRole("button", { name: "从这里分叉" })).toHaveCount(0);
    }
  } finally {
    await app.close();
  }
});

// 工单 #131: a Claude Code session Aide runs on this computer goes on in the Claude desktop app, through the app's own
// link (claude://resume?session=<Claude Code's session id>), which lists it there: from the session's settings, once
// Aide is done with its turn — while a turn runs the button says to wait, as the app would run a second process on it.
test("a Claude Code session opens in the Claude desktop app from its settings, once Aide's turn is done", async () => {
  const title = "去 Claude 里接着聊";
  const started = JSON.parse(await cli("session", "start", "--project", "demo", "--agent", "claude", "--title", title, "--prompt", "say 开始", "--wait", "-o", "json"));
  const id = started.session.session_id;
  const get = async () => JSON.parse(await cli("session", "get", id, "-o", "json")).session;
  const ref = (await get()).agent_session_id as string;
  expect(ref).toMatch(/^[0-9a-f-]{36}$/);
  const { app, page } = await launch();
  try {
    await app.evaluate(({ shell }) => {
      (globalThis as unknown as { opened: string[] }).opened = [];
      shell.openExternal = async (u: string) => void (globalThis as unknown as { opened: string[] }).opened.push(u);
    });
    await (await sessionList(page)).getByText(title, { exact: true }).click();
    await expect(page.getByRole("heading", { name: title })).toBeVisible();
    await page.getByRole("button", { name: "会话设置" }).click();
    const card = page.getByRole("complementary", { name: "任务信息" });
    const button = card.getByRole("button", { name: "在 Claude 中打开" });

    // A turn running: not yet, and it says why.
    await cli("session", "send", id, "--message", "sleep 20s\nsay 慢慢来");
    await expect.poll(async () => (await get()).status).toBe("running");
    await expect(button).toBeDisabled();
    await expect(button).toHaveAttribute("title", /这一轮结束后才能在 Claude 里接着聊/);

    // Done: it opens the session in the app by its link.
    await expect(button).toBeEnabled({ timeout: 60_000 });
    await button.click();
    await expect.poll(() => app.evaluate(() => (globalThis as unknown as { opened: string[] }).opened)).toEqual([`claude://resume?session=${ref}`]);
  } finally {
    await app.close();
  }
});
