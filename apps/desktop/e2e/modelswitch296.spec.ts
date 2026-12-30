import { expect, test } from "@playwright/test";
import { launch, pick, sessionList, snap } from "./app";

// 工单 #296: an ACP agent's session changes its model and reasoning effort in place from its composer. Its Qwen here
// switches models within a session and offers "alpha" and "beta", "beta" with the efforts low and high (FAKE_ACP_CONFIG,
// FAKE_ACP_MODELS, FAKE_ACP_EFFORTS, aide-e2e's desktop.rs); its "config" prompt says what it runs with.

test("an ACP session's model and effort change in place, the next turn in the same session", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1360, height: 900 });
    const title = `换模型-${process.pid}`;
    await page.evaluate(async (title) => {
      const call = async (method: string, body: object) =>
        (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        })).json();
      const st = await call("GetStatus", {});
      await call("StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "qwen", projectId: "demo", title, model: "alpha", prompt: "config" } });
    }, title);
    await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
    const log = page.getByRole("log", { name: "对话" });
    await expect(log).toContainText("config: alpha", { timeout: 30_000 });
    const dock = page.locator(".mbox");

    await pick(dock.getByRole("button", { name: "模型", exact: true }), /beta/);
    await expect(page.getByRole("status")).toContainText("模型已改为「beta」：下一轮起按它跑，仍在本会话");
    await expect(dock).not.toContainText("下一条会开新对话");
    const effort = dock.getByRole("button", { name: "推理强度", exact: true });
    await pick(effort, "高");
    await expect(page.getByRole("status")).toContainText("推理强度已改为「高」：下一轮起按它跑，仍在本会话");
    await expect(effort).toHaveAttribute("title", "推理强度 · 高");
    await expect(dock).not.toContainText("下一条会开新对话");
    await snap(page, "296-switched");

    const box = dock.getByRole("textbox");
    await box.fill("config");
    await box.press("Enter");
    await expect(log).toContainText("config: beta high", { timeout: 30_000 });
    await expect(page.getByRole("heading", { name: title })).toBeVisible();
    // Still the one session: none was started for the change.
    const sessions = await page.evaluate(async (title) => {
      const r = await fetch("app://aide/api/aide.local.v1.LocalService/ListSessions", { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
      return (((await r.json()).sessions ?? []) as { title: string; model?: string; effort?: string }[]).filter((x) => x.title === title);
    }, title);
    expect(sessions).toHaveLength(1);
    expect(sessions[0]).toMatchObject({ model: "beta", effort: "high" });
  } finally {
    await app.close();
  }
});
