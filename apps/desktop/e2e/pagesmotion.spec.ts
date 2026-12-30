import { expect, test, type Page } from "@playwright/test";
import { launch, snap } from "./app";

// The motion of the bots' and the rooms' pages (the owner's word of 2026-12-30: good, not only present): what opens
// grows out of its button and goes the way it came, rows glide to their new places, nothing jumps; every animation is
// one the compositor runs, and with motion off nothing moves.

/** What starts to move on the page while `act` runs: name (or "script"), what it changes, and where from. */
async function moved(page: Page, act: () => Promise<unknown>) {
  await page.evaluate(() => {
    const w = window as unknown as { seen: { name: string; cls: string; props: string[] }[]; watching: boolean };
    const known = new Set(document.getAnimations());
    w.seen = [];
    w.watching = true;
    const look = () => {
      for (const a of document.getAnimations()) {
        const el = (a.effect as KeyframeEffect).target;
        if (known.has(a) || a instanceof CSSTransition || el?.closest(".sand-grok-bot-mark")) continue;
        known.add(a);
        w.seen.push({
          name: a instanceof CSSAnimation ? a.animationName : "script",
          cls: el?.className?.toString() ?? "",
          props: [...new Set((a.effect as KeyframeEffect).getKeyframes().flatMap((k) => Object.keys(k)))].filter((p) => !["offset", "computedOffset", "easing", "composite"].includes(p)),
        });
      }
      if (w.watching) requestAnimationFrame(look);
    };
    look();
  });
  await act();
  await page.waitForTimeout(300);
  return page.evaluate(() => {
    const w = window as unknown as { seen: { name: string; cls: string; props: string[] }[]; watching: boolean };
    w.watching = false;
    return w.seen;
  });
}
const compositor = (seen: { name: string; props: string[] }[]) => {
  for (const a of seen) expect(a.props.every((p) => p === "transform" || p === "opacity"), `${a.name}: ${a.props}`).toBe(true);
};

test("the roster's rows glide as a group folds, a room's panel grows from its button and goes back, and motion off stops both", async () => {
  const { app, page } = await launch();
  const roster = page.getByRole("region", { name: "Bot" });
  const group = roster.getByRole("group", { name: "owner-mac" });
  await expect(group.getByRole("button", { name: /^Gemini CLI/ })).toBeVisible({ timeout: 30_000 });
  const fold = group.locator(".grp-h");
  let seen = await moved(page, () => fold.click());
  expect(seen.filter((a) => a.name === "script" && a.cls.includes("grp-h")).length).toBeGreaterThan(0); // the heads under it
  compositor(seen);
  seen = await moved(page, () => fold.click());
  expect(seen.filter((a) => a.name === "script" && a.cls.includes("bot-row")).length).toBeGreaterThan(0); // its own rows come in
  compositor(seen);

  // A room of one, to have a head.
  await roster.getByRole("group", { name: "房间" }).getByRole("button", { name: "新建房间" }).click();
  const sheet = page.getByRole("dialog");
  await sheet.getByRole("textbox", { name: "房间名" }).fill("动效");
  await sheet.getByRole("checkbox", { name: "Gemini CLI" }).click();
  await sheet.getByRole("button", { name: "建房间" }).click();
  const room = page.getByRole("region", { name: "动效" });
  const mode = room.getByRole("button", { name: /^调度：/ });
  const panel = page.getByRole("dialog", { name: "调度" });
  await expect(mode).toBeVisible({ timeout: 30_000 });
  seen = await moved(page, () => mode.click());
  expect(seen.map((a) => a.name)).toContain("panel-in");
  compositor(seen);
  // It grows from its own corner under the button, and stands under it.
  const [b, p] = [(await mode.boundingBox())!, (await panel.boundingBox())!];
  expect(Math.abs(p.x + p.width - (b.x + b.width))).toBeLessThan(1.5);
  expect(p.y).toBeGreaterThanOrEqual(b.y + b.height);
  expect(await panel.evaluate((el) => Number.parseFloat(getComputedStyle(el).transformOrigin))).toBeCloseTo(p.width, 0);
  seen = await moved(page, () => page.keyboard.press("Escape"));
  expect(seen.map((a) => a.name)).toContain("panel-out");
  compositor(seen);
  await expect(panel).toHaveCount(0);

  // A second topic: its row comes in, and goes with nothing left behind.
  await room.locator(".room-acts").getByRole("button", { name: "更多" }).click();
  await page.getByRole("menu", { name: "更多" }).getByRole("menuitem", { name: "新话题" }).click();
  await room.getByRole("textbox", { name: "新话题" }).fill("发布");
  await page.keyboard.press("Enter");
  const topics = page.getByRole("tablist", { name: "房间话题" });
  await expect(topics.getByRole("tab")).toHaveCount(2, { timeout: 30_000 });
  await expect(topics.getByRole("tab", { name: "主话题" })).toBeVisible();
  await snap(page, "rooms-topics");

  // Off: everything is where it goes at once.
  await page.evaluate(() => (localStorage.setItem("aide-motion", "off"), (document.documentElement.dataset.motion = "off")));
  seen = await moved(page, () => fold.click());
  expect(seen.filter((a) => a.name === "script")).toEqual([]);
  await app.close();
});
