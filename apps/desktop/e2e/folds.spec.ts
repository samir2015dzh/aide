import { expect, test, type Locator, type Page } from "@playwright/test";
import { launch, snap } from "./app";

// What opens in place (Fold.tsx): 说明… grows in and shrinks away, and with 动态效果 off is there, or gone, at once; the
// settings window's pages come from the side they are on.

/** Presses el and follows the details it is in for ms: its height at each frame from the press on. */
const heights = (el: Locator, ms: number) =>
  el.evaluate(
    (e, ms) =>
      new Promise<number[]>((res) => {
        const d = e.closest("details")!;
        const seen: number[] = [];
        const t0 = performance.now();
        const read = () => {
          seen.push(Math.round(d.getBoundingClientRect().height));
          if (performance.now() - t0 < ms) requestAnimationFrame(read);
          else res(seen);
        };
        (e as HTMLElement).click();
        requestAnimationFrame(read);
      }),
    ms,
  );

async function claudeSettings(page: Page) {
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Claude Code/ }).first().click({ timeout: 30_000 });
  await page.getByRole("region", { name: /^Claude Code/ }).getByRole("button", { name: "设置", exact: true }).click();
  return page.getByRole("region", { name: /^Claude Code.* 的设置$/ }).getByRole("region", { name: "自动预热" });
}

test("说明… opens and closes with one motion, height by height, and with 动态效果 off at once", async () => {
  const { app, page } = await launch();
  const section = await claudeSettings(page);
  await section.scrollIntoViewIfNeeded();
  const word = section.getByText("说明…");
  const told = section.getByText("最便宜的模型");
  await expect(told).toBeHidden();
  const between = (seen: number[], lo: number, hi: number) => seen.filter((h) => h > lo + 1 && h < hi - 1);
  // Opening: from the line's height to the whole of it, through what lies between and never back.
  const opened = await heights(word, 1000);
  const full = opened.at(-1)!;
  const line = Math.min(...opened);
  expect(full).toBeGreaterThan(line + 20);
  expect(between(opened, line, full).length, `heights ${opened}`).toBeGreaterThan(0);
  expect(opened).toEqual([...opened].sort((a, b) => a - b));
  await expect(told).toBeVisible();
  // Closing: the same way back, then gone.
  const closed = await heights(word, 1000);
  expect(closed.at(-1)).toBeLessThan(full);
  expect(between(closed, closed.at(-1)!, full).length, `heights ${closed}`).toBeGreaterThan(0);
  expect(closed).toEqual([...closed].sort((a, b) => b - a));
  await expect(told).toBeHidden();

  // Off: whole, or gone, at the first frame.
  await page.evaluate(() => (document.documentElement.dataset.motion = "off"));
  expect(new Set(await heights(word, 300))).toEqual(new Set([full]));
  await expect(told).toBeVisible();
  expect(new Set(await heights(word, 300))).toEqual(new Set([closed.at(-1)]));
  await expect(told).toBeHidden();
  await app.close();
});

test("the settings window's pages come from the side they are on: an item from the right, back from the left", async () => {
  const { app, page } = await launch();
  const [settings] = await Promise.all([app.waitForEvent("window"), page.evaluate(() => window.aide?.openSettings())]);
  const stage = settings.locator(".page-stage");
  const nav = settings.getByRole("navigation");
  const came = () => stage.evaluate((e) => getComputedStyle(e).animationName);
  await expect(stage).toBeVisible({ timeout: 30_000 });
  await nav.getByRole("button", { name: "账号与设备" }).click();
  await expect.poll(came).toBe("from-below");
  await nav.getByRole("button", { name: "机器", exact: true }).click();
  await expect.poll(came).toBe("from-above");
  await stage.getByRole("button", { name: /owner-mac/ }).first().click();
  await expect.poll(came).toBe("step-on");
  await snap(settings, "folds-machine");
  await settings.locator(".set-back").click();
  await expect.poll(came).toBe("step-back");

  // 更多 (and 高级) opens in place.
  await nav.getByRole("button", { name: "账号与设备" }).click();
  const more = stage.locator(".set-more");
  await more.click();
  await expect(stage.locator(".set-more-wrap .fgroup")).toBeVisible();
  await more.click();
  await expect(stage.locator(".set-more-wrap .fgroup")).toHaveCount(0);
  await app.close();
});
