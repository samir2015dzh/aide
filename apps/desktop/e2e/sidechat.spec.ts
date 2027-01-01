import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 旁聊: short questions beside a session, in the page's right column, answered by a copy of its conversation while it
// goes on with its own turn. An answer goes to the session's box as a quote, or is copied; closed and opened again it
// is the same one; a new one takes its place; no list has it. An agent that can't be held to changing nothing has none.

/** A Local API call from the app's page, as its own screens make them. */
const call = (page: Page, method: string, body: object) =>
  page.evaluate(
    async ([method, body]) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })).json(),
    [method, body] as const,
  );

/** Starts a session of the owner's own, from the app, and opens it. */
async function open(page: Page, agent: string, title: string, prompt: string): Promise<string> {
  const st = await call(page, "GetStatus", {});
  const r = await call(page, "StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent, projectId: "demo", title, prompt } });
  await (await sessionList(page)).getByRole("listitem").filter({ hasText: title }).click({ timeout: 30_000 });
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  return r.session.sessionId;
}

const clickMenu = (app: ElectronApplication, id: string) => app.evaluate(({ Menu }, id) => Menu.getApplicationMenu()?.getMenuItemById(id)?.click(), id);

test("a side chat answers beside a running session, and leaves it alone", async () => {
  test.setTimeout(180_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 860 });
  const title = "结账页在手机上错位了";
  const id = await open(page, "claude", title, "say 我先看结账页的样式\nsleep 25s\nsay 改好了，加了 3 行");
  const main = page.locator(".dmain");
  await expect(main).toContainText("我先看结账页的样式", { timeout: 30_000 });
  const before = (await call(page, "ListSessions", {})).sessions.length;

  const toggle = page.getByRole("button", { name: "旁聊", exact: true });
  await toggle.click();
  const side = page.getByRole("complementary", { name: "旁聊" });
  const box = side.getByRole("textbox", { name: "随便问问…" });
  await expect(box).toBeFocused();
  await expect(side).toContainText("不影响正在干的活");
  await expect(side).toContainText("它读过主会话的内容，只回答，不改文件");
  await expect(side.getByRole("button", { name: "问", exact: true })).toBeDisabled();
  await snap(page, "sidechat-1-open");

  await box.fill("sleep 1s\nsay sticky 平时跟着页面走，滚到边上才停住；`fixed` 一直钉在屏幕上。\\n\\n这里用 **sticky** 更合适。");
  await box.press("Enter");
  await expect(box).toHaveValue("");
  await expect(side.getByText("正在想…")).toBeVisible();
  await snap(page, "sidechat-2-asked");
  const answer = side.locator(".md").filter({ hasText: "这里用 sticky 更合适。" });
  await expect(answer).toBeVisible({ timeout: 30_000 });
  await expect(side.getByText("正在想…")).toHaveCount(0);

  // The session beside it is still in its turn, has heard nothing of it, and no list has more than it.
  await expect(page.getByRole("button", { name: /^打断/ })).toBeVisible();
  await expect(main).not.toContainText("sticky");
  const sessions = (await call(page, "ListSessions", {})).sessions;
  expect(sessions.length).toBe(before);
  expect(sessions.find((s: { sessionId: string }) => s.sessionId === id).status).toBe("SESSION_STATUS_RUNNING");

  // Quoted after what is being written there, or copied as it was written.
  const own = page.locator(".mbox textarea");
  await own.fill("就按这个改：");
  await side.getByRole("button", { name: "引用到主会话" }).click();
  await expect(own).toHaveValue("就按这个改：\n\n> sticky 平时跟着页面走，滚到边上才停住；`fixed` 一直钉在屏幕上。\n>\n> 这里用 **sticky** 更合适。\n\n");
  await side.getByRole("button", { name: "拷贝", exact: true }).click();
  await expect(side.getByRole("button", { name: "已拷贝" })).toBeVisible();
  expect(await app.evaluate(({ clipboard }) => clipboard.readText())).toContain("这里用 **sticky** 更合适。");
  await snap(page, "sidechat-3-answered");
  await page.emulateMedia({ colorScheme: "dark" });
  await snap(page, "sidechat-4-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await own.fill("");

  // Closed, it is only hidden: the menu's item (⌘J) brings the same one back.
  await side.getByRole("button", { name: "关掉旁聊" }).click();
  await expect(side).toHaveCount(0);
  await clickMenu(app, "sideChat");
  await expect(answer).toBeVisible();

  // A new one, once its first question is asked.
  await side.getByRole("button", { name: "重新开一个旁聊" }).click();
  await expect(answer).toHaveCount(0);
  await box.fill("say 新的一段");
  await box.press("Enter");
  await expect(side.locator(".md").filter({ hasText: "新的一段" })).toBeVisible({ timeout: 30_000 });
  await clickMenu(app, "sideChat");
  await clickMenu(app, "sideChat");
  await expect(side.locator(".md").filter({ hasText: "新的一段" })).toBeVisible();
  await expect(answer).toHaveCount(0);

  // In a narrow window it is over the conversation.
  await page.setViewportSize({ width: 820, height: 700 });
  await expect(side).toBeVisible();
  await snap(page, "sidechat-5-narrow");
  await page.setViewportSize({ width: 1360, height: 860 });

  await open(page, "gemini", "整理一下文档", "say 整理好了");
  await expect(main).toContainText("整理好了", { timeout: 30_000 });
  await expect(toggle).toHaveCount(0);
  await clickMenu(app, "sideChat");
  await expect(page.getByText("这条任务开不了旁聊")).toBeVisible();
  await expect(side).toHaveCount(0);
  await app.close();
});
