import { expect, test, type Page } from "@playwright/test";
import { launch, snap } from "./app";
import { sessionList } from "./sessions";

// 工单 #292 条目 3 and 4: a long message of the owner's is folded to six lines as drawn (a long line that wraps counts as
// the lines it takes), with 展开 / 收起; a short one is not, nor are the agent's replies. When the agent compacts its
// context (DSH here: nothing over ACP, the compaction in its session's log), the conversation says so where it
// happened; the owner's own DSH session that compacted says it the same way.

test.describe.configure({ timeout: 120_000 });

/** Starts a session of DSH's from the app (so it has a composer) and opens it. */
async function start(page: Page, title: string, prompt: string): Promise<void> {
  const started = await page.evaluate(
    async ([title, prompt]) => {
      const call = async (method: string, body: object) =>
        (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        })).json();
      const st = await call("GetStatus", {});
      return await call("StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "deepseek", projectId: "demo", title, prompt } });
    },
    [title, prompt],
  );
  expect(JSON.stringify(started)).toContain("sessionId");
  await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
}

/** The lines a bubble's text shows, as drawn. */
async function lines(bub: ReturnType<Page["locator"]>): Promise<number> {
  return bub.evaluate((el) => {
    const cs = getComputedStyle(el);
    return Math.round((el.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom)) / parseFloat(cs.lineHeight));
  });
}

test("a long message of the owner's folds to six lines; the context compacted is said where it happened", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const steps = Array.from({ length: 12 }, (_, i) => `第 ${i + 1} 步：把工单里这一项的改动做完，再跑一遍它的测试`);
  await start(page, `compact292-${process.pid}`, [...steps, "say 先看一遍", "compact", "say 压缩后接着做完了"].join("\n"));

  // The agent compacted its context between its two messages: said there, once.
  const note = page.getByTestId("compacted");
  await expect(note).toHaveCount(1, { timeout: 30_000 });
  await expect(note).toHaveText("上下文已压缩：前面的对话已由 Agent 概括成摘要，之后按摘要接着做");
  const order = await page.locator(".tr .vrow").evaluateAll((rows) =>
    rows.map((r) => (r.querySelector("[data-testid=compacted]") ? "compacted" : r.querySelector(".am") ? r.textContent?.includes("压缩后") ? "after" : r.textContent?.includes("先看一遍") ? "before" : "" : "")).filter(Boolean),
  );
  expect(order).toEqual(["before", "compacted", "after"]);

  // Fifteen lines (the twelve steps, then the agent's script): folded to six, 展开 shows all, 收起 folds it again.
  const bubble = page.locator(".um").filter({ hasText: "第 1 步" });
  const bub = bubble.locator(".bub");
  const unfold = bubble.getByRole("button", { name: "展开" });
  await expect(unfold).toBeVisible();
  await expect(unfold).toHaveAttribute("aria-expanded", "false");
  expect(await lines(bub)).toBe(6);
  await snap(page, "292-folded");
  await unfold.click();
  const fold = bubble.getByRole("button", { name: "收起" });
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  expect(await lines(bub)).toBe(15);
  await expect(bub).toContainText("say 压缩后接着做完了");
  await snap(page, "292-unfolded");
  await fold.click();
  await expect(bubble.getByRole("button", { name: "展开" })).toBeVisible();
  expect(await lines(bub)).toBe(6);

  // One line long enough to wrap past six lines as drawn folds too; a short message does not.
  const box = page.locator(".mbox").getByRole("textbox");
  const long = "这一段没有换行，" + "把每个改动都说清楚，再写一遍它为什么要这样改，".repeat(30) + "完。";
  await box.fill(long);
  await box.press("Enter");
  const wrapped = page.locator(".um").filter({ hasText: "这一段没有换行" });
  await expect(wrapped.getByRole("button", { name: "展开" })).toBeVisible({ timeout: 30_000 });
  expect(await lines(wrapped.locator(".bub"))).toBe(6);
  await box.fill("say 好");
  await box.press("Enter");
  const short = page.locator(".um").filter({ hasText: "say 好" });
  await expect(short).toBeVisible({ timeout: 30_000 });
  await expect(short.getByRole("button", { name: /展开|收起/ })).toHaveCount(0);
  // The agent's replies are never folded.
  await expect(page.locator(".am .um-fold")).toHaveCount(0);
  await app.close();
});

test("the owner's own DSH session says where DSH compacted it", async () => {
  const { app, page } = await launch();
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^DSH/ }).first().click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^DSH/ });
  await bot.getByRole("button", { name: /全部对话/ }).click();
  await bot.getByRole("region", { name: "它自己的会话" }).getByRole("button", { name: /整理一下这个仓库的文档/ }).click({ timeout: 30_000 });
  await expect(page.getByText("整理好了。")).toBeVisible();
  await expect(page.locator(".dsh-col").getByTestId("compacted")).toHaveText("上下文已压缩：前面的对话已由 Agent 概括成摘要，之后按摘要接着做");
  await snap(page, "292-dsh-own");
  await app.close();
});
