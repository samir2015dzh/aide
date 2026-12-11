import { expect, test } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 工单 #182 item 3: an ACP agent that says a failure as one ⚠ line and ends its turn as if it went well (Antigravity's
// notices) fails that turn, with what happened in the owner's words; the ⚠ line is never shown as its reply. The card
// offers Retry where another try can get past it, which sends the turn on.
test("a turn ending on a ⚠ network notice fails as a network failure; Retry sends it on", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  const title = `banner-${process.pid}`;
  await page.evaluate(async (title) => {
    const call = async (method: string, body: object) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })).json();
    const st = await call("GetStatus", {});
    await call("StartSession", {
      machineId: st.localMachineId,
      session: { idempotencyKey: title, agent: "gemini", projectId: "demo", title, prompt: "write a.txt hi\nstream ⚠ There was a network issue connecting to the server, please try again." },
    });
  }, title);
  await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
  const card = page.getByRole("alert").filter({ hasText: "无法连接网络" });
  await expect(card).toBeVisible({ timeout: 30_000 });
  const log = page.getByRole("log", { name: "对话" });
  // Once only: in the owner's own prompt (which scripts it), never as the agent's reply.
  await expect.poll(async () => (await log.innerText()).split("⚠ There was a network issue").length - 1).toBe(1);
  await expect(card.getByRole("button", { name: "重试" })).toBeVisible();
  await snap(page, "182-banner-failed");
  await card.getByRole("button", { name: "重试" }).click();
  await expect(log).toContainText("继续刚才被打断的任务。", { timeout: 30_000 });
  await app.close();
});
