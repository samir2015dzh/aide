import { expect, test } from "@playwright/test";
import { launch, mapHeight, snap, thisComputer, sessionList, navTo } from "./app";

test("map height waits for the first resize delivery after navigation", async () => {
  const { app, page } = await launch();
  try {
    await (await sessionList(page)).getByRole("listitem").first().click(); // Unmount the overview before observing its next first layout.
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1009, 800));
    await page.evaluate(() => {
      const real = window.ResizeObserver;
      const deliveries: (() => void)[] = [];
      (window as unknown as { deliverMapResize(): void }).deliverMapResize = () => deliveries.splice(0).forEach((f) => f());
      (window as unknown as { mapResizePending(): number }).mapResizePending = () => deliveries.length;
      window.ResizeObserver = class extends real {
        constructor(callback: ResizeObserverCallback) {
          super((entries, observer) => {
            if (entries.some((e) => e.target.classList.contains("lmap-box"))) deliveries.push(() => callback(entries, observer));
            else callback(entries, observer);
          });
        }
      };
    });
    await navTo(page, /^概览/);
    const map = page.getByRole("region", { name: "链路" });
    await expect(map).toBeVisible();
    const stage = map.locator(".lmap-stage");
    await expect(stage).toHaveJSProperty("offsetWidth", 820);
    expect(await map.locator(".lmap-box").evaluate((el) => el.clientWidth)).toBeLessThan(820);
    await expect.poll(() => page.evaluate(() => (window as unknown as { mapResizePending(): number }).mapResizePending())).toBeGreaterThan(0);
    const measurement = mapHeight(map);
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => {
      (window as unknown as { deliverMapResize(): void }).deliverMapResize();
      resolve();
    })));
    await expect.poll(() => stage.evaluate((el) => el.style.transform)).not.toBe("scale(1)");
    // The same height, but for what a DPI-scaled layout rounds differently (工单 #169: 230.40625 against 230.4062195 on Windows).
    expect(await measurement).toBeCloseTo((await map.boundingBox())!.height, 2);
  } finally {
    await app.close();
  }
});

// Work (the overview): what needs the owner, the link map of grants,
// machines and projects, what runs now (questions and failures first), what
// finished last and a year of usage, from the fixture's sessions.
test("进行中 is a card per running session: status, time worked, who started it and where; questions wait under 需要你处理, failures under 未完成", async () => {
  const { app, page } = await launch();
  const work = page.getByRole("region", { name: "进行中" });
  const cards = work.getByRole("listitem");
  // A session that asks or failed is said once, under 需要你处理 or 未完成 (工单 #193, #306), not here again.
  await expect(cards).toHaveCount(1);
  const running = cards.filter({ hasText: "跑很久" });
  await expect(running).toContainText("运行中");
  await expect(running.locator(".wc-time")).toHaveText(/^\d+:\d\d$/);
  await expect(running.locator(".wc-foot")).toHaveText(new RegExp(`bot→${thisComputer}/demo$`)); // after the grant's avatar
  // What is not asked for is not there: no coding-agent counts, no tool phase.
  await expect(work).not.toContainText("Gemini CLI");
  await expect(work).not.toContainText("sleep 1800");
  // The question waits under 需要你处理 (docs/her-team.md §14.4), the failures under 未完成 (工单 #306), and the
  // overview at the sidebar's top counts both (工单 #102; the account's avatar did, 工单 #63), as the tile does (工单 #193).
  const needs = page.getByRole("region", { name: "需要你处理" });
  await expect(needs).toContainText("选颜色");
  const broken = page.getByRole("region", { name: "未完成" });
  for (const title of ["限流", "崩溃"]) {
    await expect(broken).toContainText(title);
    await expect(needs).not.toContainText(title);
  }
  const count = async (l: typeof needs) => Number((await l.locator(".sec-h .n").innerText()).trim());
  expect(await count(broken)).toBeGreaterThanOrEqual(2);
  const n = String(await count(needs)); // 未完成 counts its own (所有者 2026-12-22)
  await expect(page.locator(".ov-tile.need b")).toHaveText(n);
  // The tiles say what the sections say (所有者 2026-12-11): 需要你处理, 进行中.
  await expect(page.getByRole("group", { name: "一览" }).getByRole("button")).toContainText([/需要你处理$/, /已完成$/, /进行中$/]);
  await expect(page.getByRole("navigation", { name: "导航" }).getByRole("button", { name: /^概览/ }).locator(".nav-count")).toHaveText(n);
  await snap(page, "overview");
  await cards.first().click();
  await expect(page.getByRole("heading", { name: "跑很久" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "概览" })).toHaveCount(0);
  await app.close();
});

test("pointers are macOS's: the hand on text links only, the arrow on the map's cards; the hub's icon follows light and dark", async () => {
  const { app, page } = await launch();
  const map = page.getByRole("region", { name: "链路" });
  const cursor = (l: ReturnType<typeof page.locator>) => l.evaluate((el) => getComputedStyle(el).cursor);
  for (const name of ["bot", thisComputer, "demo", "+ 连接更多", "+ 添加机器"]) expect(await cursor(map.getByRole("button", { name, exact: true }))).toBe("default");
  expect(await cursor(page.getByRole("button", { name: "管理授权…" }))).toBe("pointer");
  // The session list: a heading the arrow, a text link the hand; then back to the overview.
  expect(await cursor((await sessionList(page)).getByRole("button", { name: /^已结束/ }))).toBe("default");
  expect(await cursor(page.getByRole("button", { name: "显示已归档" }))).toBe("pointer");
  await navTo(page, /^概览/);
  const icon = map.locator(".lmap-icon");
  expect(await icon.evaluate((el) => (el as HTMLElement).offsetWidth)).toBe(72); // before scaling to the window
  // The tile, and the mark in the page's ink: near black on light, near white on dark.
  const look = () => icon.evaluate((el) => getComputedStyle(el).backgroundImage + getComputedStyle(el.querySelector(".hm-mark")!).color);
  await page.emulateMedia({ colorScheme: "light" });
  const light = await look();
  expect(light).toContain("rgb(255, 255, 255)");
  expect(light).toContain("rgb(28, 28, 33)");
  await snap(page, "overview-hub-light");
  await page.emulateMedia({ colorScheme: "dark" });
  const dark = await look();
  expect(dark).toContain("rgb(42, 42, 48)");
  expect(dark).toContain("rgb(237, 237, 241)");
  await snap(page, "overview-hub-dark");
  await app.close();
});

test("a node clicked on the link map narrows 正在干活, names the condition and marks it on each card", async () => {
  const { app, page } = await launch();
  const map = page.getByRole("region", { name: "链路" });
  // The headline: today's sessions and how they ended; today's tokens are 用量's 今天 alone (工单 #193).
  const today = map.getByRole("status", { name: "今天" });
  await expect(today).toHaveText(/^今天 6 个任务 · 完成 2 · 出错 2$/);
  const bot = map.getByRole("button", { name: "bot", exact: true });
  await expect(bot).toContainText("个人 Agent"); // its grant is not about to expire
  // Hovering a grant shows where it may work: here, every machine and project.
  await bot.hover();
  await expect(map.locator(".lm-edge.scope")).toHaveCount(2); // hub → this Mac, this Mac → demo
  await snap(page, "overview-scope");
  await page.mouse.move(0, 0);
  await expect(map.locator(".lm-edge.scope")).toHaveCount(0);
  for (const legend of ["运行中", "等你回答", "出错"]) await expect(map).toContainText(legend);
  const work = page.getByRole("region", { name: "进行中" });
  const condition = work.getByRole("status");
  const cards = work.getByRole("listitem");

  for (const [name, text, mark] of [
    ["bot", "bot 发起的任务", "bot"],
    [thisComputer, `${thisComputer} 上的任务`, thisComputer],
    ["demo", "demo 项目的任务", "demo"],
  ]) {
    const node = map.getByRole("button", { name, exact: true });
    await node.click();
    await expect(node).toHaveAttribute("aria-pressed", "true");
    await expect(condition).toContainText(text);
    await expect(condition).toContainText("1 个");
    await expect(cards).toHaveCount(1);
    await expect(cards.first().locator(".hit")).toHaveText(new RegExp(`${mark}$`));
  }
  await page.mouse.move(0, 0);
  await snap(page, "overview-pick");
  // Clicking it again, the hub or 显示全部 goes back to all.
  await map.getByRole("button", { name: "demo", exact: true }).click();
  await expect(condition).toHaveCount(0);
  await bot.click();
  await map.locator(".lmap-hub").click();
  await expect(condition).toHaveCount(0);
  await bot.click();
  await condition.getByRole("button", { name: "显示全部" }).click();
  await expect(condition).toHaveCount(0);
  await expect(bot).toHaveAttribute("aria-pressed", "false");

  // A machine's settings are in its context menu now that a click drills down.
  await app.evaluate(({ ipcMain }) => {
    ipcMain.removeHandler("popup-menu");
    ipcMain.handle("popup-menu", (_e, items: { label?: string }[]) => ((globalThis as unknown as { shown: unknown }).shown = items.map((i) => i.label), null));
  });
  await map.getByRole("button", { name: thisComputer }).click({ button: "right" });
  await expect.poll(() => app.evaluate(() => (globalThis as unknown as { shown: unknown }).shown)).toEqual(["机器设置…"]);
  await app.close();
});

// 用量: the fixture's turns, counted by the machine and read by aided (QueryWork), on today's cell.
test("用量 shows a year of tokens with today's turns", async () => {
  const { app, page } = await launch();
  const usage = page.getByRole("region", { name: "用量" });
  await expect(usage).toContainText("近一年 · tokens");
  await expect(usage.getByRole("img", { name: /^近一年 \d+(\.\d)?[KM]? tokens，1 天有用量$/ })).toBeVisible();
  await expect(usage).toContainText("连续使用1 天");
  // 分组 (工单 #142): the year's tokens by coding agent to start with, or by the machine that ran them; either way
  // the parts add up to the year's total (here one agent on this computer did it all). The fixture's sessions go
  // on, so the total and its parts are read together until they agree.
  const group = usage.getByRole("radiogroup", { name: "分组" });
  await expect(group.getByRole("radio")).toHaveText(["按编码 Agent", "按机器"]);
  await expect(group.getByRole("radio", { name: "按编码 Agent" })).toHaveAttribute("aria-checked", "true");
  const parts = usage.locator(".u-part");
  const reconciles = (name: string) =>
    expect(async () => {
      const total = await usage.locator(".u-big b").textContent();
      await expect(parts).toHaveText([`${name}${total}100%`], { timeout: 2_000 });
    }).toPass({ timeout: 30_000 });
  await reconciles("Gemini");
  await group.getByRole("radio", { name: "按机器" }).click();
  await expect(group.getByRole("radio", { name: "按机器" })).toHaveAttribute("aria-checked", "true");
  await expect(group.getByRole("radio", { name: "按编码 Agent" })).toHaveAttribute("aria-checked", "false");
  await reconciles(thisComputer);
  await expect(group.getByRole("radio", { name: "按机器" })).toHaveAttribute("title", /个人 Agent 跟着账号走/);
  // A day's tip names its parts too, and they are the day's tokens.
  await expect(async () => {
    await page.mouse.move(0, 0);
    await usage.locator(".u-cells .today").hover();
    const day = (await usage.locator(".u-tip b").textContent({ timeout: 2_000 }))!.replace(/ tokens$/, "");
    await expect(usage.locator(".u-tip .u-parts")).toHaveText(`${thisComputer}${day}`, { timeout: 2_000 });
  }).toPass({ timeout: 30_000 });
  await snap(page, "overview-usage-machine");
  // Back by agent, the same total again; the grouping is kept while the app runs, as the overview comes and goes.
  await group.getByRole("radio", { name: "按编码 Agent" }).click();
  await reconciles("Gemini");
  await group.getByRole("radio", { name: "按机器" }).click();
  await (await sessionList(page)).getByRole("listitem").first().click();
  await navTo(page, /^概览/);
  await expect(usage.getByRole("radiogroup", { name: "分组" }).getByRole("radio", { name: "按机器" })).toHaveAttribute("aria-checked", "true");
  await usage.getByRole("radiogroup", { name: "分组" }).getByRole("radio", { name: "按编码 Agent" }).click();
  // The tip is up while the pointer is on the cell. 用量 is the page's last section, under lists that grow and
  // shrink as the fixture's sessions go on: when one does, the cell moves from under a pointer that stays where
  // it is, and the tip goes with it. So the pointer is put on the cell again until the tip is read and measured.
  await expect(async () => {
    await page.mouse.move(0, 0);
    await usage.locator(".u-cells .today").hover();
    await expect(usage).toContainText(/\d+ tokens · \d+ 个任务/, { timeout: 2_000 });
    const cardBox = (await usage.locator(".card.usage").boundingBox())!;
    const tipBox = (await usage.locator(".u-tip").boundingBox({ timeout: 2_000 }))!;
    expect(tipBox.x).toBeGreaterThanOrEqual(cardBox.x - 1);
    expect(tipBox.x + tipBox.width).toBeLessThanOrEqual(cardBox.x + cardBox.width + 1);
  }).toPass({ timeout: 30_000 });
  await snap(page, "overview-usage");
  await app.close();
});

// One line across the top, as in Apple Music: the title and the sidebar's
// first row (the overview itself, 工单 #102; its first bot before, 工单 #63) are centred near the same height. Adding
// lives in the sidebar.
test("the overview's title and the sidebar's first button share a centre line", async () => {
  const { app, page } = await launch();
  const centre = async (l: ReturnType<typeof page.locator>) => {
    const b = (await l.boundingBox())!;
    return b.y + b.height / 2;
  };
  const title = await centre(page.getByRole("heading", { name: "概览", level: 1 }));
  const first = await centre(page.locator(".side-nav .nav-i").first());
  console.log("centres", { title, first });
  expect(Math.abs(title - first)).toBeLessThanOrEqual(40);
  await expect(page.getByRole("button", { name: "新建", exact: true })).toHaveCount(0);
  await app.close();
});

test("the overview stays centered when resizing the window or hiding the sidebar", async () => {
  const { app, page } = await launch();
  try {
    await expect(page.getByRole("heading", { name: "概览", level: 1 })).toBeVisible();
    for (const width of [980, 1360]) {
      await app.evaluate(({ BrowserWindow }, width) => BrowserWindow.getAllWindows()[0].setContentSize(width, 900), width);
      for (const sidebar of [true, false]) {
        if (!sidebar) await page.getByRole("button", { name: "隐藏边栏" }).click();
        await page.locator(".mainwrap").evaluate((el) => Promise.all(el.getAnimations().map((animation) => animation.finished)));
        await expect.poll(() => page.locator(".ov").evaluate((el) => {
          const scroll = el.parentElement!;
          const box = el.getBoundingClientRect();
          const left = box.left - scroll.getBoundingClientRect().left;
          const right = scroll.clientWidth - left - box.width;
          return Math.abs(left - right);
        })).toBeLessThanOrEqual(1);
        const layout = await page.locator(".ov").evaluate((el) => ({
          width: el.getBoundingClientRect().width,
          available: el.parentElement!.clientWidth,
          overflow: el.parentElement!.scrollWidth - el.parentElement!.clientWidth,
        }));
        expect(layout.width).toBeCloseTo(Math.min(980, layout.available), 0);
        expect(layout.overflow).toBeLessThanOrEqual(1);
        await snap(page, `overview-centered-${width}-${sidebar ? "sidebar" : "no-sidebar"}`);
        if (!sidebar) await page.getByRole("button", { name: "显示边栏" }).click();
      }
    }
  } finally {
    await app.close();
  }
});

// 工单 #165: a failed session the overview shows is archived from it, as from its row in the list; it leaves the overview
// at once and the line that says so undoes it. A failed one is shown under 未完成 alone (工单 #193, #306), archived there.
test("a failed session is archived from the overview, and the line that says so undoes it", async () => {
  const { app, page } = await launch();
  try {
    const card = page.getByRole("region", { name: "未完成" }).getByRole("listitem").filter({ hasText: "限流" });
    await expect(card).toHaveCount(1);
    await card.getByRole("button", { name: "归档" }).click();
    const said = page.getByRole("status").filter({ hasText: "已归档「限流」" });
    await expect(said).toBeVisible();
    await expect(card).toHaveCount(0);
    await said.getByRole("button", { name: "撤销" }).click();
    await expect(card).toHaveCount(1);
  } finally {
    await app.close();
  }
});

test("many idle projects on a machine fold into a per-machine cluster card with a popover picker", async () => {
  const { app, page } = await launch();
  try {
    const map = page.getByRole("region", { name: "链路" });
    await expect(map).toBeVisible();
    // Add 4 extra idle projects on this computer via the real LocalService API so this machine has 1 active (demo) + 4 idle.
    const { machines } = await page.evaluate(async () =>
      (await fetch("app://aide/api/aide.local.v1.LocalService/ListMachines", { method: "POST", headers: { "content-type": "application/json" }, body: "{}" })).json(),
    );
    const localMachine = machines.find((m: { local?: boolean }) => m.local);
    const fs = await import("node:fs");
    const os = await import("node:os");
    const path = await import("node:path");
    const extras = ["alpha", "beta", "gamma", "delta"];
    for (const projectId of extras) {
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), `aide-e2e-${projectId}-`));
      await page.evaluate(
        async ({ machineId, projectId, dir }) => {
          const r = await fetch("app://aide/api/aide.local.v1.LocalService/AddProject", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({ machineId, projectId, path: dir }),
          });
          if (!r.ok) throw new Error(await r.text());
        },
        { machineId: localMachine.machineId, projectId, dir },
      );
    }
    // Live project "demo" stays directly visible; the 4 idle folders fold into one "其余 4 个项目" cluster card.
    await expect(map.getByRole("button", { name: "demo", exact: true })).toBeVisible();
    const cluster = map.locator(".lm-node.cluster");
    await expect(cluster).toHaveCount(1);
    await expect(cluster).toContainText("其余 4 个项目");
    await snap(page, "overview-project-cluster-closed");

    // Clicking the cluster opens the floating dialog listing all 4 idle folders without growing the stage.
    const hBefore = (await map.boundingBox())!.height;
    await cluster.click();
    const dialog = map.locator(".lm-cluster-card");
    await expect(dialog).toBeVisible();
    const localLabel = process.platform === "win32" ? "这台电脑" : "这台 Mac";
    await expect(dialog.locator(".lm-cluster-h b")).toHaveText(`${localLabel} · 其余 4 个项目`);
    for (const name of extras) {
      await expect(dialog.getByRole("listitem").filter({ hasText: name })).toHaveCount(1);
    }
    const mapBox = (await map.boundingBox())!;
    const dlgBox = (await dialog.boundingBox())!;
    expect(mapBox.height).toBeCloseTo(hBefore, 1);
    expect(dlgBox.y + dlgBox.height).toBeLessThanOrEqual(mapBox.y + mapBox.height + 1);
    await snap(page, "overview-project-cluster-open");

    // Picking a project from the popover closes the popover and floats the picked project out on the map.
    await dialog.getByRole("listitem").filter({ hasText: "alpha" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(map.getByRole("button", { name: "alpha", exact: true })).toHaveAttribute("aria-pressed", "true");
    await expect(cluster).toContainText("其余 3 个项目");
    await snap(page, "overview-project-cluster-picked");

    // Clicking the picked project again clears the filter and folds it back into the cluster.
    await map.getByRole("button", { name: "alpha", exact: true }).click();
    await expect(cluster).toContainText("其余 4 个项目");
  } finally {
    await app.close();
  }
});

test("collapsed sidebar machine group keeps its waiting badge and narrow BotPage folds TaskBoard into a drawer", async () => {
  const { app, page } = await launch();
  try {
    // Use an explicit wide viewport so 1024px virtual displays (Windows CI) don't clamp .bot-page below 820px first.
    await page.setViewportSize({ width: 1280, height: 800 });
    await expect.poll(() => page.evaluate(() => innerWidth)).toBe(1280);
    // Collapse the machine group in the sidebar: Gemini CLI has 1 waiting session, so the collapsed header shows "1".
    const group = page.locator('.side-bots [role=group][aria-label="owner-mac"]');
    const header = group.locator(".grp-h");
    await header.click();
    await expect(header).toHaveAttribute("aria-expanded", "false");
    await expect(header.locator(".cnt-w")).toHaveText("1");
    // Re-expand and open Gemini CLI bot page (which has TaskBoard items).
    await header.click();
    await group.getByRole("button", { name: /Gemini CLI/ }).click();
    const bot = page.getByRole("region", { name: "Gemini CLI", exact: true });
    await expect(bot.getByRole("complementary", { name: "任务看板" })).toBeVisible();
    // Narrow the viewport so .bot-page < 820px: TaskBoard auto-collapses so the chat keeps full width.
    await page.setViewportSize({ width: 760, height: 760 });
    await expect.poll(() => page.evaluate(() => innerWidth)).toBe(760);
    await expect(bot.getByRole("complementary", { name: "任务看板" })).toHaveCount(0);
    // Toggle button opens TaskBoard as an overlay drawer, and Escape dismisses it.
    await bot.getByRole("radiogroup", { name: "视图" }).getByRole("radio", { name: "任务看板" }).click();
    await expect(bot.locator(".bot-board.over")).toBeVisible();
    await snap(page, "bot-narrow-board-drawer");
    await page.keyboard.press("Escape");
    await expect(bot.locator(".bot-board.over")).toHaveCount(0);
  } finally {
    await app.close();
  }
});

test("an update downloading in the background: the sidebar's reminder turns a round ring around its arrow, light and dark (所有者 2026-12-16)", async () => {
  const { app, page } = await launch();
  try {
    await expect(await sessionList(page)).toBeVisible();
    // What the updater sends while it downloads, sent here as it would be: this machine's build has no feed to download from.
    await app.evaluate(({ BrowserWindow }) => {
      const info = { version: "0.2.32", autoDownload: true, checkedAt: Date.now(), attemptedAt: Date.now(), snoozedVersion: "", snoozedUntil: 0, update: { state: "downloading", version: "0.2.33" } };
      for (const w of BrowserWindow.getAllWindows()) w.webContents.send("update", info);
    });
    const reminder = page.getByRole("button", { name: /正在下载 0\.2\.33/ });
    await expect(reminder).toBeVisible();
    await expect(reminder).toContainText("可以关闭此窗口，下载会在后台继续。");
    const ring = (await reminder.locator(".upd-dl").boundingBox())!;
    expect(ring.width).toBeGreaterThanOrEqual(24);
    expect(Math.abs(ring.width - ring.height)).toBeLessThan(1);
    const text = (await reminder.locator("b").boundingBox())!;
    expect(ring.x + ring.width).toBeLessThanOrEqual(text.x); // beside the words, not under them
    await snap(page, "update-downloading");
    await page.emulateMedia({ colorScheme: "dark" });
    await snap(page, "update-downloading-dark");
  } finally {
    await app.close();
  }
});
