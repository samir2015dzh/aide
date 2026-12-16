import { expect, test } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 工单 #287: the window the agent says its context has (ACP usage_update.size; DSH: what the owner set for a model of
// their own, 1048576) is what the bar under the composer shows, not a family's usual figure; a turn that says none
// leaves it as the agent last said.
test("the context window shown is the one the agent says", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const title = `ctx287-${process.pid}`;
  const started = await page.evaluate(async (title) => {
    const call = async (method: string, body: object) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      })).json();
    const st = await call("GetStatus", {});
    return await call("StartSession", {
      machineId: st.localMachineId,
      session: { idempotencyKey: title, agent: "deepseek", projectId: "demo", title, prompt: "context-size 1048576\ntokens 52000 300\nsay 查完了" },
    });
  }, title);
  expect(JSON.stringify(started)).toContain("sessionId");
  await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
  const ctx = page.locator(".ctel-ctx");
  await expect(ctx).toContainText("/ 1M", { timeout: 30_000 });
  await expect(ctx).toHaveAttribute("title", /1,048,576/);
  await snap(page, "287-context-1m");

  // The next turn says no window: the agent's last word stays.
  const box = page.locator(".mbox").getByRole("textbox");
  await box.fill("tokens 60000 200\nsay 再查一遍");
  await box.press("Enter");
  await expect(page.getByText("再查一遍", { exact: true }).last()).toBeVisible({ timeout: 30_000 });
  await expect(ctx).toContainText("/ 1M");
  await app.close();
});
