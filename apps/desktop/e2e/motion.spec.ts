import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { launch, sessionList, sys } from "./app";

// What moves on the main window, and that the page itself does no work for
// it: every animation is one the compositor runs (transform and opacity
// only), a comet rides its session's link exactly as the link is drawn,
// and while nothing happens the only changes to the page are its clocks,
// all ticking in the same frame.

/** The page's changes over ms: [element class, kind] of each, by the batch (task) they came in. */
async function changes(page: Page, ms: number): Promise<string[][]> {
  return page.evaluate(
    (ms) =>
      new Promise<string[][]>((res) => {
        const batches: string[][] = [];
        // The bots' faces are live characters (工单 #83): their engine redraws them frame by frame, by design, so
        // what they change is left out; everything else on the page still changes only its clocks.
        const mo = new MutationObserver((ms) => {
          const batch = ms.flatMap((m) => {
            const el = m.target instanceof Element ? m.target : m.target.parentElement;
            return el?.closest(".sand-grok-bot-mark") ? [] : [`${el?.classList[0] ?? el?.tagName} ${m.type}`];
          });
          if (batch.length) batches.push(batch);
        });
        mo.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
        setTimeout(() => (mo.disconnect(), res(batches)), ms);
      }),
    ms,
  );
}

test("the overview's motion is all the compositor's: comets ride the running session's link, and a question pings", async () => {
  const { app, page } = await launch();
  const map = page.getByRole("region", { name: "链路" });
  // One running session: two comets of a head and five tail dots each.
  await expect(map.locator(".lm-comet")).toHaveCount(2);
  await expect(map.locator(".lm-comet i")).toHaveCount(12);
  await expect(map.locator(".lmap-pings .ping")).toHaveCount(1); // 选颜色 waits on its question
  await expect.poll(() => page.evaluate(() => document.getAnimations().length)).toBeGreaterThan(12);

  const animated = await page.evaluate(() =>
    document.getAnimations().map((a) => ({
      name: a instanceof CSSAnimation ? a.animationName : "script",
      props: [...new Set((a.effect as KeyframeEffect).getKeyframes().flatMap((k) => Object.keys(k)))].filter((p) => !["offset", "computedOffset", "easing", "composite"].includes(p)),
    })),
  );
  for (const a of animated) expect(a.props.every((p) => p === "transform" || p === "opacity"), `${a.name}: ${a.props}`).toBe(true);
  const names = new Set(animated.map((a) => a.name));
  for (const n of ["wc-sweep", "lm-beat", "lm-ring", "lm-breathe", "ping"]) expect(names, n).toContain(n);

  // Each dot where the link puts it: u of the way along (the document's time over the comet's
  // duration, plus its phase), less its place in the tail; faded in and out at the ends.
  for (let i = 0; i < 4; i++) {
    const off = await page.evaluate(() => {
      const flows = [...document.querySelectorAll<SVGPathElement>(".lmap-back .lm-flow")];
      const t = document.timeline.currentTime as number;
      let where = 0;
      let fade = 0;
      for (const g of document.querySelectorAll<HTMLElement>(".lm-comet")) {
        const p = flows[Number(g.dataset.i)];
        const u = (t / Number(g.dataset.dur) + Number(g.dataset.o)) % 1;
        for (const c of g.querySelectorAll<HTMLElement>("i")) {
          const want = p.getPointAtLength(Math.max(0, u - Number(c.dataset.t) * 0.011) * p.getTotalLength());
          const m = new DOMMatrix(getComputedStyle(c).transform);
          where = Math.max(where, Math.hypot(m.e - want.x, m.f - want.y));
          fade = Math.max(fade, Math.abs(Number(getComputedStyle(c).opacity) - Number(c.dataset.a) * Math.min(1, Math.min(u, 1 - u) * 10)));
        }
      }
      return { where, fade };
    });
    expect(off.where).toBeLessThan(0.15);
    expect(off.fade).toBeLessThan(0.002);
    await page.waitForTimeout(450);
  }
  await app.close();
});

test("while nothing happens, the page changes only its clocks, all in the same frame", async () => {
  const { app, page } = await launch();
  const running = page.getByRole("region", { name: "进行中" }).getByRole("listitem").filter({ hasText: "跑很久" });
  await expect(running.locator(".wc-time")).toHaveText(/^\d+:\d\d$/);
  await page.waitForTimeout(1500); // the first lists and the usage are in
  let batches = await changes(page, 3200);
  expect(batches.flat().length).toBeGreaterThan(0);
  for (const c of batches.flat()) expect(c).toMatch(/^wc-time characterData$/);
  // The sidebar beside it has no clock while its rows are titles alone (docs/her-team.md §16). With their
  // metadata, a running row's clock ticks with the card's.
  await sessionList(page); // the list is the page 全部任务 now (工单 #63)
  await page.getByRole("button", { name: "视图选项" }).click();
  await page.getByRole("menu", { name: "视图选项" }).getByRole("menuitem", { name: /显示/ }).hover();
  await page.getByRole("menu", { name: "显示" }).getByRole("menuitemcheckbox", { name: "元数据" }).click();
  const row = (await sessionList(page)).getByRole("listitem").filter({ hasText: "跑很久" });
  await row.click();
  await expect(row.locator(".stime")).toHaveText(/^\d+:\d\d$/);
  // Opening the session also starts the syntax worker; its reply is not a clock tick.
  await page.locator(".sm2.cmd .hl").first().waitFor({ timeout: 4000 }).catch(() => {});
  await page.waitForTimeout(1500);
  batches = await changes(page, 3200);
  expect(batches.flat().length).toBeGreaterThan(0);
  for (const b of batches) expect(b.some((c) => c.startsWith("stime")), b.join(", ")).toBe(true);

  // The running session's page: its clocks only (the bar's, the card's, the list's).
  await (await sessionList(page)).getByText("跑很久", { exact: true }).click();
  await expect(page.getByRole("region", { name: "这一轮" })).toContainText("运行中");
  // The command's colours come from a worker, a moment after its text
  // (Code.tsx): they are in, or the worker has given up (2.5 s), before the
  // page is watched.
  await page.locator(".sm2.cmd .hl").first().waitFor({ timeout: 4000 }).catch(() => {});
  await page.waitForTimeout(1000);
  for (const c of (await changes(page, 2200)).flat()) expect(c).toMatch(/^(el|insp-time|stime) characterData$/);
  await app.close();
});

/** Watches for `sel` to start going (`.leaving`): its animations then, whether it takes input, and how long until it is gone. */
async function watchLeaving(page: Page, sel: string) {
  await page.evaluate((sel) => {
    type Seen = { inert: boolean; anims: { name: string; props: string[] }[]; gone: number };
    const w = window as unknown as { leaving?: Seen };
    delete w.leaving;
    let from = 0;
    const mo = new MutationObserver(() => {
      const el = document.querySelector<HTMLElement>(`${sel}.leaving`);
      if (el && !w.leaving) {
        from = performance.now();
        w.leaving = {
          inert: el.inert,
          anims: el.getAnimations().map((a) => ({
            name: (a as CSSAnimation).animationName,
            props: [...new Set((a.effect as KeyframeEffect).getKeyframes().flatMap((k) => Object.keys(k)))].filter((p) => !["offset", "computedOffset", "easing", "composite"].includes(p)),
          })),
          gone: -1,
        };
      } else if (w.leaving && w.leaving.gone < 0 && !document.querySelector(sel)) {
        w.leaving.gone = performance.now() - from;
        mo.disconnect();
      }
    });
    mo.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["class"] });
  }, sel);
}

/** What watchLeaving saw, once `sel` is gone. */
async function left(page: Page) {
  type Seen = { inert: boolean; anims: { name: string; props: string[] }[]; gone: number };
  await expect.poll(() => page.evaluate(() => (window as unknown as { leaving?: Seen }).leaving?.gone ?? -1)).toBeGreaterThan(0);
  return page.evaluate(() => (window as unknown as { leaving: Seen }).leaving);
}

test("what comes in goes the way it came, quicker, and takes no input meanwhile: a sheet, a toast and the search", async () => {
  const { app, page } = await launch();
  await expect(await sessionList(page)).toBeVisible();
  const command = (c: string) =>
    (app as ElectronApplication).evaluate((_, c) => (globalThis as unknown as { aideTest: { mainWindow(): { webContents: { send(ch: string, c: string): void } } } }).aideTest.mainWindow().webContents.send("command", c), c);

  // A sheet's copy brings a toast; it goes on its own after a while.
  await command("addMachine");
  const sheet = page.getByRole("dialog");
  await sheet.getByRole("radiogroup", { name: "安装方式" }).getByRole("radio", { name: "终端命令" }).click();
  await watchLeaving(page, ".toast");
  await sheet.getByRole("button", { name: sys("拷贝", "复制") }).click();
  await expect(page.locator(".toast")).toHaveText(sys("已拷贝", "已复制"));
  let seen = await left(page);
  expect(seen.inert).toBe(true);
  expect(seen.anims).toEqual([{ name: "toast-out", props: ["opacity", "transform"] }]);
  expect(seen.gone).toBeGreaterThan(100);
  expect(seen.gone).toBeLessThan(1000);

  // The sheet, closed with Esc: it rises a little as it fades, as it came down; the scrim fades with it.
  await watchLeaving(page, ".sheet");
  await page.keyboard.press("Escape");
  seen = await left(page);
  expect(seen.inert).toBe(true);
  expect(seen.anims).toEqual([{ name: "sheet-out", props: ["opacity", "transform"] }]);
  await expect(page.locator(".sheet-scrim")).toHaveCount(0);

  // The search, closed with Esc: it shrinks a little as it fades, as it grew in.
  await page.locator(".side-top").getByRole("button", { name: "搜索" }).click();
  await expect(page.getByRole("dialog", { name: "搜索任务" }).getByRole("textbox")).toBeFocused();
  await watchLeaving(page, ".pal");
  await page.keyboard.press("Escape");
  seen = await left(page);
  expect(seen.inert).toBe(true);
  expect(seen.anims).toEqual([{ name: "pal-out", props: ["opacity", "transform"] }]);
  await expect(page.locator(".scrim")).toHaveCount(0);
  await app.close();
});

/** Runs `act` in the page and says what then moves with the app's own glides (glide.tsx): where, and what of it. */
async function glides(page: Page, act: () => Promise<unknown>) {
  await page.evaluate(() => {
    const w = window as unknown as { glides: { on: string; props: string[] }[] };
    w.glides = [];
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (this: HTMLElement, frames, o) {
      if ((o as KeyframeAnimationOptions).id === "glide") w.glides.push({ on: this.dataset.glide ?? this.classList[0], props: Object.keys(frames as object) });
      return animate.call(this, frames, o);
    };
  });
  await act();
  await page.waitForTimeout(100);
  return page.evaluate(() => (window as unknown as { glides: { on: string; props: string[] }[] }).glides);
}

test("what is chosen glides to its new place, a list's rows make room, and a menu that closes fades as it was", async () => {
  const { app, page } = await launch();
  const list = await sessionList(page);
  await list.getByText("写 hello", { exact: true }).click();
  await expect(list.locator(".srow.sel .selbar")).toHaveCount(1);

  // The ground of the chosen row goes over to the next one, by a transform alone.
  let seen = await glides(page, () => list.getByText("崩溃", { exact: true }).click());
  expect(seen.filter((g) => g.on === "selbar")).toEqual([{ on: "selbar", props: ["transformOrigin", "transform"] }]);
  await expect(page.locator(".selbar")).toHaveCount(1);

  // A group folds: the rows under it close up, none jumps.
  for (const where of [".tasks-col", ".side-bots"]) {
    const group = page.locator(`${where} .grp-h`).first();
    seen = await glides(page, () => group.click());
    expect(seen.length, where).toBeGreaterThan(2);
    for (const g of seen) expect(g.props, g.on).toEqual(["transform"]);
    await group.click();
    await expect(group).toHaveAttribute("aria-expanded", "true");
  }

  // A menu: gone for whoever asks the page, a picture of it fading where it was, then that too.
  await list.getByRole("listitem").filter({ hasText: "崩溃" }).hover();
  await list.getByRole("listitem").filter({ hasText: "崩溃" }).getByRole("button", { name: "更多操作" }).click();
  await expect(page.getByRole("menu", { name: "更多操作" })).toBeVisible();
  await watchLeaving(page, ".vmenu");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menu")).toHaveCount(0);
  const menu = await left(page);
  expect(menu.inert).toBe(true);
  expect(menu.anims).toEqual([{ name: "menu-out", props: ["opacity", "transform"] }]);

  // Off, nothing glides: it is just there.
  await page.evaluate(() => (document.documentElement.dataset.motion = "off"));
  expect(await glides(page, () => list.getByText("写 hello", { exact: true }).click())).toEqual([]);
  await expect(page.locator(".srow.sel")).toContainText("写 hello");
  await app.close();
});

test("动态效果 is one switch: on by default, off stops everything at once in every window, and it rules over the system", async () => {
  const { app, page } = await launch();
  const moving = () => page.evaluate(() => document.getAnimations().filter((a) => a.playState === "running" && (a.effect?.getTiming().iterations ?? 1) === Infinity).length);
  const root = page.locator("html");
  await expect(root).toHaveAttribute("data-motion", "on");
  await expect.poll(moving).toBeGreaterThan(0);
  const [settings] = await Promise.all([app.waitForEvent("window"), page.evaluate(() => window.aide?.openSettings())]);
  const sw = settings.getByRole("switch", { name: "动态效果" });
  await expect(sw).toBeChecked();
  if (process.env.AIDE_SCREENS) await settings.screenshot({ path: `${process.env.AIDE_SCREENS}/motion-switch.png` });
  await sw.click();
  await expect(sw).not.toBeChecked();
  await expect(root).toHaveAttribute("data-motion", "off");
  await expect.poll(moving).toBe(0);
  // Chosen here, it is on even where the system asks for less.
  await sw.click();
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect(root).toHaveAttribute("data-motion", "on");
  // Nothing chosen: the system's own setting rules.
  await page.evaluate(() => localStorage.removeItem("aide-motion"));
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))); // the page has heard of it
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect(root).toHaveAttribute("data-motion", "off");
  await app.close();
});
