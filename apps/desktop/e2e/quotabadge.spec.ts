import { expect, test, type Page } from "@playwright/test";
import { launch, snap } from "./app";
import { sessionList } from "./sessions";

// 所有者 2026-12-19：「这个黄色的预计 24 小时好丑」，随后附参考图：「两个圈，内圈代表周限额，外圈代表五小时限额」。The session
// bar's plan usage (#265, #304) is two rings, outer the five hours and inner the week, each arc what is left (所有者裁定
// 「改成剩余吧」), with the two numbers left beside them in the same colours; nothing filled orange. Here Claude Code's
// five hours are 20% used and its week 64% with three days left of it, so the week runs out first: its ring and number
// orange, 80% and 36% left.

test.describe.configure({ timeout: 120_000 });

/** Starts a Claude Code session from the app and opens it. */
async function start(page: Page, title: string): Promise<void> {
  const started = await page.evaluate(async (title) => {
    const call = async (method: string, body: object) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      })).json();
    const st = await call("GetStatus", {});
    return await call("StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "claude", projectId: "demo", title, prompt: "看一眼" } });
  }, title);
  expect(JSON.stringify(started)).toContain("sessionId");
  await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
}

test("the quota badge is two rings, outer the five hours and inner the week, the week's orange when it runs out", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1180, height: 760 });
  await start(page, `quotabadge-${process.pid}`);

  const badge = page.getByTestId("session-quota-badge");
  await expect(badge).toBeVisible({ timeout: 60_000 });
  const outer = badge.locator(".qb-ring.qb-outer");
  const inner = badge.locator(".qb-ring.qb-inner");
  await expect(inner).toHaveClass(/qb-warn/, { timeout: 60_000 });
  await expect(outer).toHaveAttribute("data-pct", "80");
  await expect(inner).toHaveAttribute("data-pct", "36");
  await expect(inner.locator(".qb-arc")).toHaveAttribute("stroke-dasharray", "36 100");
  await expect(badge.locator(".qb-n.qb-outer")).toHaveText("80%");
  await expect(badge.locator(".qb-n.qb-inner")).toHaveText("36%");
  const tip = (await badge.getAttribute("title")) ?? "";
  expect(tip).toContain("5 小时：剩余 80%");
  expect(tip).toMatch(/每周：剩余 36% · 每小时 [\d.]+% · 约 .+后耗尽/);

  // Each number the colour of its ring; the week's orange; the badge itself not filled.
  const look = await badge.evaluate((el) => {
    const probe = document.createElement("span");
    probe.style.color = "var(--orange-t)";
    probe.style.background = "var(--orange-bg)";
    el.appendChild(probe);
    const orange = getComputedStyle(probe).color;
    const orangeBg = getComputedStyle(probe).backgroundColor;
    probe.remove();
    const color = (sel: string) => getComputedStyle(el.querySelector(sel)!).color;
    return {
      orange,
      orangeBg,
      bg: getComputedStyle(el).backgroundColor,
      innerArc: getComputedStyle(el.querySelector(".qb-inner .qb-arc")!).stroke,
      outerArc: getComputedStyle(el.querySelector(".qb-outer .qb-arc")!).stroke,
      innerNum: color(".qb-n.qb-inner"),
      outerNum: color(".qb-n.qb-outer"),
    };
  });
  expect(look.innerArc).toBe(look.orange);
  expect(look.innerNum).toBe(look.orange);
  expect(look.outerNum).toBe(look.outerArc);
  expect(look.bg).not.toBe(look.orangeBg);
  await snap(page, "quotabadge");

  // One line, never under the buttons on the right. As the bar narrows (the session list stays open beside it) it
  // gives way: the numbers first (1000 wide), then the whole badge (900 wide, the header then ~130px).
  const nums = badge.locator(".qb-nums");
  for (const [width, shown] of [[1180, "all"], [1000, "rings"], [900, "none"]] as const) {
    await page.setViewportSize({ width, height: 760 });
    if (shown === "none") {
      await expect(badge).toBeHidden();
      continue;
    }
    await expect(badge).toBeVisible();
    await expect(nums).toBeVisible({ visible: shown === "all" });
    expect(Math.round((await badge.boundingBox())!.height)).toBeLessThanOrEqual(22); // at a part of a pixel it reads 22.000004
    const fit = await badge.evaluate((el) => ({
      right: el.getBoundingClientRect().right,
      next: el.closest(".ctitle-wrap")!.nextElementSibling!.getBoundingClientRect().left,
    }));
    expect(fit.right).toBeLessThanOrEqual(fit.next);
    if (shown === "rings") await snap(page, "quotabadge-narrow");
  }
  await app.close();
});
