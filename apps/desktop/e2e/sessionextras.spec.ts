import { expect, test, type Page } from "@playwright/test";
import { cli, launch, openFromSearch, snap } from "./app";

// A session's extras (工单 #270): forward, hand off and schedule are the app's sheets (a title and a line under it,
// grouped rows, Cancel and the action at the foot; Esc closes them; no × and no browser select or checkbox); the
// agent's todos take the page's right column, where its sessions list is, docking it when it was not shown; the
// composer's "+ 指令" chip sits on the composer's left edge and opens the chat commands, a sheet too.

/** A session of its own, finished, opened from the search: its sessions list on the right (工单 #193). */
async function openOwn(page: Page, title: string) {
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", title, "--prompt", "say 好了", "--wait");
  await page.setViewportSize({ width: 1440, height: 800 });
  await openFromSearch(page, title);
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
}

// Started from the app itself (as the owner does), so its composer is there: a session the CLI started can't be written to here.
async function startOwn(page: Page, title: string) {
  await page.setViewportSize({ width: 1440, height: 800 });
  await page.evaluate(async (title) => {
    const call = async (method: string, body: object) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })).json();
    const st = await call("GetStatus", {});
    await call("StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "gemini", projectId: "demo", title, prompt: "say 好了" } });
  }, title);
  await openFromSearch(page, title);
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
}

async function more(page: Page, item: string) {
  await page.locator(".ctool").getByRole("button", { name: "更多" }).click();
  await page.getByRole("menu", { name: "更多" }).getByRole("menuitem", { name: item }).click();
}

test("forward, hand off and schedule are sheets: grouped rows, switches and pickers, Esc or Cancel closes them", async () => {
  const { app, page } = await launch();
  try {
    await openOwn(page, "转交与定时");

    await more(page, "转发消息");
    const forward = page.getByRole("dialog", { name: "转发消息" });
    await expect(forward).toContainText("把这条消息连同附件交给另一个会话；对方回复后会回到这里。");
    await expect(forward.getByRole("button", { name: "目标会话" })).toBeVisible();
    await expect(forward.getByRole("switch", { name: "让目标 Bot 回复" })).toHaveAttribute("aria-checked", "true");
    await expect(forward.getByRole("switch", { name: "连同原消息附件一起转发" })).toHaveAttribute("aria-checked", "true");
    await expect(forward.getByLabel("转发内容")).toHaveValue(/好了/);
    await expect(forward.locator("select, input[type=checkbox]")).toHaveCount(0);
    await expect(forward.getByRole("button", { name: "关闭" })).toHaveCount(0);
    await expect(forward.getByRole("button", { name: "取消" })).toBeVisible();
    await snap(page, "270-forward");
    await page.keyboard.press("Escape");
    await expect(forward).toBeHidden();

    await more(page, "跨引擎交接");
    const handoff = page.getByRole("dialog", { name: "跨引擎交接" });
    await expect(handoff.getByRole("button", { name: "目标机器" })).toBeVisible();
    await expect(handoff.getByRole("button", { name: "目标引擎" })).toBeVisible();
    await expect(handoff.getByLabel("目标", { exact: true })).toHaveValue("转交与定时");
    await expect(handoff.getByLabel("已完成")).toBeVisible();
    await expect(handoff.getByLabel("待办剩余")).toBeVisible();
    await expect(handoff.locator("select, input[type=checkbox]")).toHaveCount(0);
    await snap(page, "270-handoff");
    await handoff.getByRole("button", { name: "取消" }).click();
    await expect(handoff).toBeHidden();

    await more(page, "定时派单");
    const schedule = page.getByRole("dialog", { name: "定时派单" });
    await expect(schedule).toContainText("到点后把下面的指令发进这个会话；时间按会话所在机器的时钟。");
    // The one segmented control, and the app's own time and number fields, never the browser's (C 桌面分段、勾选).
    const kinds = schedule.getByRole("radiogroup", { name: "触发频率" });
    await expect(kinds.getByRole("radio")).toHaveText(["仅一次", "每天", "工作日", "每小时"]);
    await expect(kinds.getByRole("radio", { name: "仅一次" })).toHaveAttribute("aria-checked", "true");
    const runAt = schedule.getByLabel("执行时间");
    await expect(runAt).not.toHaveAttribute("type", "datetime-local");
    await expect(runAt).toHaveValue(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/);
    // The arrow keys move the choice, as in a native radio group.
    await kinds.getByRole("radio", { name: "仅一次" }).focus();
    await page.keyboard.press("ArrowRight");
    await expect(kinds.getByRole("radio", { name: "每天" })).toHaveAttribute("aria-checked", "true");
    await expect(kinds.getByRole("radio", { name: "每天" })).toBeFocused();
    const time = schedule.getByLabel("时间", { exact: true });
    await expect(time).not.toHaveAttribute("type", "time");
    await expect(time).toHaveValue("09:00");
    // ↑ / ↓ step the part under the caret: the hour, then the minute.
    await time.focus();
    await time.evaluate((e: HTMLInputElement) => e.setSelectionRange(0, 0));
    await page.keyboard.press("ArrowUp");
    await expect(time).toHaveValue("10:00");
    await time.evaluate((e: HTMLInputElement) => e.setSelectionRange(4, 4));
    await page.keyboard.press("ArrowDown");
    await expect(time).toHaveValue("10:59");
    await time.fill("09:00");
    await snap(page, "270-schedule-daily");
    await kinds.getByRole("radio", { name: "每小时" }).click();
    const minute = schedule.getByRole("spinbutton", { name: "每小时的第几分" });
    await expect(minute).not.toHaveAttribute("type", "number");
    await expect(minute).toHaveValue("0");
    await minute.press("ArrowUp");
    await expect(minute).toHaveValue("1");
    await minute.press("End");
    await expect(minute).toHaveValue("59");
    const defer = schedule.getByRole("switch", { name: "机器离线时延后补发" });
    await expect(defer).toHaveAttribute("aria-checked", "true");
    await defer.click();
    await expect(defer).toHaveAttribute("aria-checked", "false");
    await expect(schedule.getByRole("button", { name: "创建定时" })).toBeDisabled();
    await schedule.getByLabel("定时发送的提示词").fill("say 早");
    await expect(schedule.getByRole("button", { name: "创建定时" })).toBeEnabled();
    await expect(schedule.locator("select, input[type=checkbox]")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(schedule).toBeHidden();
  } finally {
    await app.close();
  }
});

test("the agent's todos take the right column, docking it when hidden; closed, the sessions list is back", async () => {
  const { app, page } = await launch();
  try {
    await openOwn(page, "待办侧栏");
    const list = page.getByRole("complementary", { name: "会话列表" });
    const toggle = page.getByRole("button", { name: "会话列表", exact: true });
    await toggle.click();
    await expect(list).toHaveCount(0);

    await more(page, "智能体待办");
    const todos = page.getByRole("complementary", { name: "智能体待办" });
    await expect(todos).toBeVisible();
    // Docked as the sessions list is: the window's right edge, its width; the list is not shown under it.
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(list).toHaveCount(0);
    const box = (await todos.boundingBox())!;
    expect(Math.round(box.x + box.width)).toBe(1440);
    expect(Math.round(box.width)).toBe(288);
    await expect(todos).toContainText("当前会话还没有待办事项。");
    await snap(page, "270-todos-empty");

    await todos.getByRole("textbox", { name: "添加一条待办…" }).fill("补升级注意事项");
    await todos.getByRole("textbox", { name: "补充备注（可选）…" }).fill("Apple Pay 需要商户证书");
    await todos.getByRole("button", { name: "添加" }).click();
    const open = todos.getByRole("group", { name: "进行中" });
    await expect(open).toContainText("补升级注意事项");
    await expect(open).toContainText("Apple Pay 需要商户证书");
    await expect(open).toContainText("你记下");
    const check = todos.getByRole("checkbox", { name: "补升级注意事项" });
    await expect(check).toHaveAttribute("aria-checked", "false");
    await expect(page.locator("input[type=checkbox]")).toHaveCount(0);
    await check.click();
    await expect(todos.getByRole("group", { name: "已完成" })).toContainText("补升级注意事项");
    await expect(check).toHaveAttribute("aria-checked", "true");
    await snap(page, "270-todos");
    await todos.locator(".todo-row").hover();
    await todos.getByRole("button", { name: "删除" }).click();
    await expect(todos).toContainText("当前会话还没有待办事项。");

    await todos.getByRole("button", { name: "关闭" }).click();
    await expect(todos).toHaveCount(0);
    await expect(list).toBeVisible();
  } finally {
    await app.close();
  }
});

test("the box's + opens the chat commands as a sheet; a pinned one is a chip over the box", async () => {
  const { app, page } = await launch();
  try {
    await startOwn(page, "聊天指令");
    const mbox = page.locator(".mbox");
    const commands = async () => {
      await mbox.getByRole("button", { name: "更多", exact: true }).click();
      await page.getByRole("menuitem", { name: "自定义聊天指令" }).click();
    };
    await expect(mbox.locator(".chat-cmds-bar")).toHaveCount(0); // none pinned: no row of its own
    await commands();
    const sheet = page.getByRole("dialog", { name: "自定义聊天指令" });
    await expect(sheet).toContainText("暂无自定义聊天指令。");
    await expect(sheet.getByRole("switch", { name: "点击直接发送" })).toHaveAttribute("aria-checked", "false");
    await expect(sheet.getByRole("switch", { name: "置顶" })).toHaveAttribute("aria-checked", "true");
    await expect(sheet.locator("select, input[type=checkbox]")).toHaveCount(0);
    await snap(page, "270-cmdmgr");
    await sheet.getByLabel("指令名", { exact: true }).fill("e2e汇总");
    await sheet.getByLabel("提示词", { exact: true }).fill("把今天的改动汇总一下");
    await sheet.getByRole("button", { name: "添加" }).click();
    await expect(sheet.getByRole("list", { name: "已有指令" }).getByRole("listitem", { name: "/e2e汇总" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(sheet).toBeHidden();

    // Pinned, its chip is above the composer, on its left edge; a click puts its prompt in the box.
    const chipBox = (await mbox.getByRole("button", { name: "/e2e汇总" }).boundingBox())!;
    const composerBox = (await mbox.locator(".composer").boundingBox())!;
    expect(Math.abs(chipBox.x - composerBox.x)).toBeLessThanOrEqual(1);
    await mbox.getByRole("button", { name: "/e2e汇总" }).click();
    await expect(mbox.getByRole("textbox", { name: "发给 Gemini CLI 的消息" })).toHaveValue("把今天的改动汇总一下");

    // Deleted again, so no other spec meets it.
    await commands();
    await sheet.getByRole("listitem", { name: "/e2e汇总" }).getByRole("button", { name: "删除" }).click();
    await expect(sheet).toContainText("暂无自定义聊天指令。");
    await sheet.getByRole("button", { name: "完成" }).click();
    await expect(sheet).toBeHidden();
    await expect(mbox.getByRole("button", { name: "/e2e汇总" })).toHaveCount(0);
  } finally {
    await app.close();
  }
});
