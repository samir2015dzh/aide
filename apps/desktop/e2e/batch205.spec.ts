import { expect, test } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// 工单 #205, #206, #208, #209, #211, #217:
// - #205: BotPage (new conversation empty state) and SessionPage stick the composer to the bottom of the window
//   with zero dead blank gap between composer and quota bar even after resizing taller;
// - #217: Quota bar displays "更新于 HH:MM" and refreshes in-place on click;
// - #209: Pinned stage checklist progress bar renders above the chat log and auto-collapses when all items complete;
// - #208: Session stats overlay opens from the session toolbar;
// - #206: Inline edit-and-resend on a user bubble forks the conversation and navigates to the new session;
// - #211: Failed Antigravity session offers one-click Rescue into a new session with RescuedBanner.

test("composer sticks to bottom across window resizes; quota bar shows timestamp and refreshes on click", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1280, height: 760 });
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Antigravity/ }).first().click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^Antigravity/ });

  // Trigger initial Antigravity usage check so quota bar & timestamp show (#217).
  const quotaBtn = bot.getByTestId("quota-refresh-btn");
  await expect(bot.locator(".composer")).toBeVisible({ timeout: 30_000 });

  // Verify #205 layout geometry at 760px height and after resizing taller to 1040px.
  for (const h of [760, 1040]) {
    await page.setViewportSize({ width: 1280, height: h });
    await expect
      .poll(async () => {
        const comp = await bot.locator(".composer").boundingBox();
        const box = await bot.locator(".composer-box").boundingBox();
        const foot = await bot.locator(".composer-foot").boundingBox();
        if (!comp || !box || !foot) return null;
        const innerGap = foot.y - (box.y + box.height);
        const bottomGap = h - (comp.y + comp.height);
        return { innerGap: Math.round(innerGap), bottomGap: Math.round(bottomGap) };
      })
      .toEqual(
        expect.objectContaining({
          innerGap: expect.any(Number),
          bottomGap: expect.any(Number),
        }),
      );
    const comp = (await bot.locator(".composer").boundingBox())!;
    const box = (await bot.locator(".composer-box").boundingBox())!;
    const foot = (await bot.locator(".composer-foot").boundingBox())!;
    expect(foot.y - (box.y + box.height)).toBeLessThan(28);
    expect(h - (comp.y + comp.height)).toBeLessThan(48);
  }
  await snap(page, "205-botpage-bottom");

  // Trigger CheckAgents for antigravity if quota hasn't loaded yet, then verify "更新于" & click-to-refresh (#217).
  await page.evaluate(async () => {
    const call = async (method: string, body: object) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      })).json();
    const st = await call("GetStatus", {});
    await call("CheckAgents", { machineId: st.localMachineId, onPurpose: true, agent: "antigravity" });
  });
  await expect(quotaBtn).toBeVisible({ timeout: 30_000 });
  await expect(quotaBtn.locator(".ctel-updated")).toContainText("更新于", { timeout: 30_000 });
  await quotaBtn.click();
  await expect(quotaBtn).toContainText(/更新于/);
  await snap(page, "217-quota-refresh");
  await app.close();
});

test("stage checklist bar, session stats overlay, inline edit-and-resend fork, and Antigravity session rescue", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });

  const title = `agy-flow-${process.pid}`;
  await page.evaluate(async (title) => {
    const call = async (method: string, body: object) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      })).json();
    const st = await call("GetStatus", {});
    await call("StartSession", {
      machineId: st.localMachineId,
      session: {
        idempotencyKey: title,
        agent: "antigravity",
        projectId: "demo",
        title,
        prompt: "tokens 8000 300 5000 500 100\nsay - [x] 扫描工作区\\n- [ ] 修改登录组件",
      },
    });
  }, title);

  await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });

  // #205 on SessionPage: .mbox sticks to the bottom of the window.
  const dock = page.locator(".mbox");
  await expect(dock).toBeVisible({ timeout: 30_000 });
  const dockBox = (await dock.boundingBox())!;
  expect(900 - (dockBox.y + dockBox.height)).toBeLessThan(48);

  // #209: Pinned stage checklist progress bar shows 1/2, expands, then auto-collapses when all items complete.
  const checklist = page.getByTestId("stage-checklist");
  await expect(checklist).toBeVisible({ timeout: 30_000 });
  await expect(checklist).toContainText("1/2");
  const checklistBtn = checklist.locator(".stage-checklist-bar");
  await checklistBtn.click();
  await expect(checklistBtn).toHaveAttribute("aria-expanded", "true");
  await snap(page, "209-checklist-open");

  const composerBox = dock.getByRole("textbox");
  await composerBox.fill("say - [x] 扫描工作区\\n- [x] 修改登录组件");
  await composerBox.press("Enter");
  await expect(checklist).toContainText("2/2", { timeout: 30_000 });
  await expect(checklistBtn).toHaveAttribute("aria-expanded", "false");

  // #208: Session stats button opens detailed stats overlay.
  const statsBtn = page.getByTestId("session-stats-btn");
  await statsBtn.click();
  const statsOverlay = page.locator(".agy-stats-overlay");
  await expect(statsOverlay).toBeVisible({ timeout: 30_000 });
  await snap(page, "208-stats-overlay");
  await statsBtn.click();
  await expect(statsOverlay).toHaveCount(0);

  // #206: Inline edit-and-resend on user bubble forks and switches to the branched session.
  const firstBubble = page.locator(".um").first();
  await firstBubble.hover();
  await firstBubble.getByTestId("inline-edit").click({ force: true });
  const editInput = firstBubble.getByTestId("inline-edit-input");
  await expect(editInput).toBeVisible();
  await editInput.fill("say branched-from-inline-edit");
  await firstBubble.getByTestId("inline-edit-submit").click();
  await expect(page.getByTestId("session-lineage")).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole("log", { name: "对话" })).toContainText("branched-from-inline-edit", { timeout: 30_000 });
  await snap(page, "206-inline-edit-forked");

  // #211: Failed Antigravity session offers Rescue button -> creates rescued session with provenance banner.
  const rescueTitle = `agy-broken-${process.pid}`;
  await page.evaluate(async (rescueTitle) => {
    const call = async (method: string, body: object) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      })).json();
    const st = await call("GetStatus", {});
    await call("StartSession", {
      machineId: st.localMachineId,
      session: {
        idempotencyKey: rescueTitle,
        agent: "antigravity",
        projectId: "demo",
        mode: "danger-full-access",
        title: rescueTitle,
        prompt: "write draft.txt rescued-ui\nfail Requested entity was not found.",
      },
    });
  }, rescueTitle);

  await (await sessionList(page)).getByText(rescueTitle, { exact: true }).click({ timeout: 30_000 });
  const rescueBtn = page.getByTestId("session-rescue");
  await expect(rescueBtn).toBeVisible({ timeout: 30_000 });
  await snap(page, "211-rescue-card");
  await rescueBtn.click();
  await expect(page.getByTestId("session-rescued-banner")).toBeVisible({ timeout: 30_000 });
  await snap(page, "211-rescued-session");

  await app.close();
});
