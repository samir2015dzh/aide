import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { codingAgentIds, codingAgentTitle } from "@aide/ui/agents";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { answerMenu, cli, fixture, gitRepo, launch, onWindows, pick, pickAnswers, snap, thisComputer, sys } from "./app";
import { navTo } from "./sessions";

// The settings window: a window of its own (⌘,), laid out as System
// Settings, for what is set up once and changed rarely.

async function openSettings(app: ElectronApplication, page: Page, tab?: string): Promise<Page> {
  const [win] = await Promise.all([app.waitForEvent("window"), page.evaluate((t) => window.aide?.openSettings(t), tab)]);
  await win.waitForLoadState();
  return win;
}

async function api<T = Record<string, never>>(page: Page, method: string, body: object = {}): Promise<T> {
  return page.evaluate(
    async ([m, b]) => {
      const r = await fetch(`app://aide/api/aide.local.v1.LocalService/${m}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(b) });
      return r.json();
    },
    [method, body] as const,
  );
}

const projects = async (page: Page) => (await api<{ projects?: { path: string; agents?: string[] }[] }>(page, "ListProjects")).projects ?? [];

const page_ = (settings: Page, name: string) => settings.getByRole("main", { name });
const nav = (settings: Page, name: string) => settings.getByRole("navigation", { name: "设置" }).getByRole("button", { name: new RegExp(`^${name}`) });

test("settings opens on 通用; 授权 lists the grants, one opens its scope, and disconnecting asks first", async () => {
  const { app, page } = await launch();
  const settings = await openSettings(app, page);
  await expect(nav(settings, "通用")).toHaveAttribute("aria-current", "page");
  const general = page_(settings, "通用");
  await expect(general.getByRole("switch", { name: "新任务" })).toHaveAttribute("aria-checked", "true");
  const login = general.getByRole("switch", { name: "登录时打开 Aide" });
  await expect(login).toHaveAttribute("aria-checked", "false");
  await login.click();
  await expect(login).toHaveAttribute("aria-checked", "true");
  expect((await page.evaluate(() => window.aide?.loginItem()))?.on).toBe(true);
  const turnDone = general.getByRole("switch", { name: "Agent 回复了" });
  await expect(turnDone).toHaveAttribute("aria-checked", "false");
  await turnDone.click();
  await expect(turnDone).toHaveAttribute("aria-checked", "true");
  // Kept by the main process, which posts the notifications.
  expect((await page.evaluate(() => window.aide?.getPreferences()))?.notifyTurnDone).toBe(true);
  await snap(settings, "settings-general");

  await nav(settings, "授权").click();
  await expect(settings).toHaveTitle("授权");
  const grants = page_(settings, "授权");
  const bot = grants.getByRole("list", { name: "授权" }).getByRole("button", { name: /bot/ });
  // A row says when it was last used, which tells grants apart (the bot started the fixture's sessions).
  await expect(bot).toContainText(/(刚刚|分钟前|小时前)用过/);
  // Approved with no time limit (ttl_days 0): long-lived since WO #3.
  await expect(bot).toContainText("长期有效");
  await snap(settings, "settings-grants");

  // Connecting one is the Connect page's, once (工单 #137 P29): from here a way there, no second button; and every
  // grant named one way.
  await expect(grants.getByRole("button", { name: "连接 Agent…" })).toHaveCount(0);
  await grants.getByRole("button", { name: "要连接新的 Agent，到「连接」页。" }).click();
  await expect(settings.getByRole("main", { name: "连接" }).getByRole("tab", { name: "助手" })).toHaveAttribute("aria-selected", "true");
  await nav(settings, "授权").click();

  await bot.click();
  await expect(grants).toContainText("所有项目（包括以后添加的）");
  await expect(grants).toContainText("Gemini CLI");
  await expect(grants).toContainText("长期有效");
  // The rarely needed, folded.
  await expect(grants).not.toContainText(/今天 \d+ 个/);
  await grants.getByRole("button", { name: "更多" }).click();
  await expect(grants).toContainText(/今天 \d+ 个 · 一共 \d+ 个/);
  await snap(settings, "settings-grant");

  await grants.getByRole("button", { name: "断开…" }).click();
  const dialog = settings.getByRole("dialog", { name: "断开「bot」？" });
  await expect(dialog).toContainText("它会立即失去访问");
  await snap(settings, "settings-grants-revoke");
  await dialog.getByRole("button", { name: "取消" }).click();
  await expect(dialog).toBeHidden();

  await grants.getByRole("button", { name: "修改范围…" }).click();
  await expect(settings.getByRole("dialog", { name: "修改「bot」可以用什么" })).toBeVisible();
  await settings.keyboard.press("Escape");
  await expect(settings.getByRole("dialog")).toHaveCount(0);

  // ‹ goes back to the list.
  await settings.getByRole("button", { name: "返回授权" }).click();
  await expect(bot).toBeVisible();
  await bot.click();

  // The main window's search, narrowed to this grant.
  await grants.getByRole("button", { name: "更多" }).click();
  await grants.getByRole("button", { name: "在主窗口里查看" }).click();
  const palette = page.getByRole("dialog", { name: "搜索任务" });
  await expect(palette.getByRole("button", { name: "授权" })).toHaveText("bot");
  await expect(palette.getByRole("listbox", { name: "搜索结果" }).getByRole("option").first()).toBeVisible();
  await app.close();
});

test("an agent's name and avatar change together: its character's shape and colour, kept in its grant and shown in the list", async () => {
  const { app, page } = await launch();
  const settings = await openSettings(app, page, "grants");
  const grants = page_(settings, "授权");
  const list = grants.getByRole("list", { name: "授权" });
  await list.getByRole("button", { name: /bot/ }).click();
  const grant = async () => (await api<{ clients?: { label: string; icon?: string; image?: string }[] }>(settings, "ListClients")).clients?.find((c) => /bot/i.test(c.label));

  // Clicking its face opens the sheet: the one avatar editor (工单 #83), its seed's look picked to start with.
  await grants.locator(".dhero-av").click();
  const dialog = settings.getByRole("dialog", { name: "名字和头像" });
  const name = dialog.getByRole("textbox", { name: "名字" });
  await expect(name).toHaveValue("bot");
  await expect(dialog.getByRole("group", { name: "形状" }).getByRole("button")).toHaveCount(26);
  await expect(dialog.getByRole("group", { name: "颜色" }).getByRole("button")).toHaveCount(11);
  await expect(dialog.getByRole("button", { name: "恢复默认头像" })).toHaveCount(0);
  await name.fill("bot of mine");
  await dialog.getByRole("group", { name: "形状" }).getByRole("button", { name: "小房子" }).click();
  await dialog.getByRole("group", { name: "颜色" }).getByRole("button", { name: "绿" }).click();
  await snap(settings, "settings-grant-look");
  await dialog.getByRole("button", { name: "存储" }).click();
  await expect(dialog).toBeHidden();
  await expect(grants.locator(".dhero")).toContainText("bot of mine");
  expect(await grant()).toMatchObject({ label: "bot of mine", icon: "bot:house:green" });
  await settings.getByRole("button", { name: "返回授权" }).click();
  const face = list.getByRole("button", { name: /bot of mine/ }).locator(".sand-grok-bot-mark");
  await expect(face).toHaveAttribute("data-grok-shape", "house");
  await expect(face).toHaveAttribute("data-grok-color", "green");

  // Back as it was, for the other tests: its name, its seed's look.
  await list.getByRole("button", { name: /bot of mine/ }).click();
  await grants.getByRole("button", { name: "名字和头像…" }).click();
  await name.fill("bot");
  await dialog.getByRole("button", { name: "恢复默认头像" }).click();
  await dialog.getByRole("button", { name: "存储" }).click();
  await expect(dialog).toBeHidden();
  expect(await grant()).toMatchObject({ label: "bot" });
  expect((await grant())?.icon ?? "").toBe("");
  await app.close();
});

test("only an agent that asked to be woken has a wake group: its link opens the setup, a pasted block split, a wrong key caught, then it wakes for every name, shows its rings, and stops", async () => {
  // The bot's routine: a webhook that takes one key.
  const calls: { type?: string; as?: string; raw: string }[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      calls.push({ ...JSON.parse(raw || "{}"), raw });
      res.statusCode = req.headers.authorization === "Bearer crsr_test" ? 200 : 401;
      res.end();
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/hook`;
  const { app, page } = await launch();
  // The bot asks to be woken (message wake); its owner opens the link it gives, as macOS hands the app an aide:// link.
  const askedLink = async (...as: string[]) => {
    const link: string = JSON.parse(await cli(...as, "message", "wake", "-o", "json")).wake.link;
    expect(link).toMatch(/^aide:\/\/wake\?code=/);
    await app.evaluate(({ app }, l) => app.emit("open-url", { preventDefault() {} }, l), link);
  };
  try {
    const settings = await openSettings(app, page);
    const grants = page_(settings, "授权");
    const openBot = async () => {
      await nav(settings, "通用").click();
      await nav(settings, "授权").click();
      await grants.getByRole("list", { name: "授权" }).getByRole("button", { name: /bot/ }).click();
      await expect(grants.getByText("可以用什么")).toBeVisible();
    };
    await openBot();
    const wake = grants.getByRole("list", { name: "新消息提醒" });
    // Nothing to set up from here: not every agent can be woken.
    await expect(wake).toHaveCount(0);
    await expect(grants.getByRole("button", { name: "设置…" })).toHaveCount(0);

    // The bot has handled what waits for it (the receipts of the turns it
    // asked for, 工单 #273), so a ring below is for the new message alone.
    const waiting: string[] = JSON.parse(await cli("message", "list", "-o", "json")).messages.map((m: { id: string }) => m.id);
    if (waiting.length) await cli("message", "ack", ...waiting);

    await askedLink();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toContainText("第 1 步，共 2 步");
    await expect(dialog.getByRole("heading", { name: "叫醒 bot" })).toBeVisible();
    await expect(dialog).toContainText("bot 已经建好一个只由 Webhook 触发的定时任务");
    await snap(page, "main-wake-link");
    // Grok's Webhook section pasted whole: the URL and key go to their boxes.
    await dialog.getByLabel("地址（POST to）").fill(`POST to\n${url}\nkey\nwrong`);
    await expect(dialog.getByLabel("地址（POST to）")).toHaveValue(url);
    await expect(dialog.getByLabel("密钥（key）")).toHaveValue("wrong");
    // A wrong key: the first ring says so, and nothing is kept.
    await dialog.getByRole("button", { name: "叫醒一次试试" }).click();
    await expect(dialog).toContainText("没叫醒");
    await expect(dialog).toContainText("对方回复 401：密钥不对");
    await dialog.getByRole("button", { name: "返回修改" }).click();
    await dialog.getByLabel("密钥（key）").fill("crsr_test");
    await dialog.getByRole("button", { name: "叫醒一次试试" }).click();
    await expect(dialog).toContainText("设置好了");
    await expect(dialog).toContainText("以后有新消息，Aide 都会这样叫醒它");
    expect(calls.map((c) => c.type)).toEqual(["aide.check", "aide.check"]);
    await snap(page, "main-wake-ok");
    await dialog.getByRole("button", { name: "完成" }).click();
    // A signing secret not copied asks before the sheet closes (工单 #291 #6).
    await dialog.getByRole("button", { name: "仍然关闭" }).click({ timeout: 3_000 }).catch(() => {});

    await openBot();
    const row = wake.getByRole("button", { name: /叫醒 bot/ });
    await expect(row).toContainText("已开");
    await expect(row).toContainText("叫醒过");
    await snap(settings, "settings-wake-listed");

    // A message for a bot of it without a doorbell of its own wakes it, naming
    // the bot and nothing more.
    await cli("message", "send", "--to", "bot/Tech Demos", "--message", "the review is ready");
    await expect.poll(() => calls.find((c) => c.type === "aide.message")?.as, { timeout: 30_000 }).toBe("tech-demos");
    expect(calls.map((c) => c.raw).join()).not.toContain("the review is ready");

    // Its rings, newest first; then it stops, and the group goes with it.
    await row.click();
    const sheet = settings.getByRole("dialog");
    await expect(sheet.getByRole("heading", { name: "叫醒 bot" })).toBeVisible();
    const recent = sheet.getByRole("list", { name: "最近几次" });
    await expect(recent.getByRole("listitem").first()).toContainText("tech-demos 有新消息 · 收到了");
    await expect(recent).toContainText("试一次 · 收到了");
    await snap(settings, "settings-wake-manage");
    // Asked in place, in the sheet (工单 #291 #5).
    await sheet.getByRole("button", { name: "停止叫醒…" }).click();
    await sheet.getByRole("group", { name: /^不再叫醒 bot？/ }).getByRole("button", { name: "停止叫醒", exact: true }).click();
    await expect(wake).toHaveCount(0);

    // One bot of several sharing the connection asks for itself: its link names it.
    await askedLink("--as", "Research");
    await expect(dialog.getByRole("heading", { name: "叫醒 research" })).toBeVisible();
    await dialog.getByLabel("地址（POST to）").fill(`${url} crsr_test`);
    await dialog.getByRole("button", { name: "叫醒一次试试" }).click();
    await expect(dialog).toContainText("设置好了");
    await dialog.getByRole("button", { name: "完成" }).click();
    // A signing secret not copied asks before the sheet closes (工单 #291 #6).
    await dialog.getByRole("button", { name: "仍然关闭" }).click({ timeout: 3_000 }).catch(() => {});
    await openBot();
    await expect(wake.getByRole("button", { name: /叫醒 research/ })).toBeVisible();
    await expect(wake.getByRole("button")).toHaveCount(1);

    // 工单 #228: a bot with an endpoint of its own gives it with its key, from a file. The request waits in 需要你处理
    // without any link opened; its approval shows the webhook and only the key's fingerprint, and one click sets it up.
    const keyFile = path.join(os.tmpdir(), `aide-e2e-key-${process.pid}`);
    fs.writeFileSync(keyFile, "Bearer crsr_test");
    try {
      const asked = JSON.parse(await cli("--as", "Ops", "message", "wake", "--url", url, "--authorization-file", keyFile, "-o", "json"));
      expect(asked.wake.problems ?? []).toEqual([]);
    } finally {
      fs.rmSync(keyFile, { force: true });
    }
    await settings.close();
    await navTo(page, /^概览/);
    const needs = page.getByRole("region", { name: "需要你处理" });
    await expect(needs).toContainText("bot · ops 请求设置门铃", { timeout: 45_000 });
    await expect(needs).not.toContainText("crsr_test");
    await needs.getByRole("button", { name: "核对并批准" }).click();
    await expect(dialog.getByRole("heading", { name: "批准 ops 的门铃" })).toBeVisible();
    await expect(dialog).toContainText(url);
    await expect(dialog).toContainText("sha256");
    await expect(dialog).not.toContainText("crsr_test");
    await snap(page, "main-wake-approve");
    await dialog.getByRole("button", { name: "批准并试叫一次" }).click();
    await expect(dialog).toContainText("设置好了");
    await dialog.getByRole("button", { name: "完成" }).click();
    // A signing secret not copied asks before the sheet closes (工单 #291 #6).
    await dialog.getByRole("button", { name: "仍然关闭" }).click({ timeout: 3_000 }).catch(() => {});
    await expect(needs.getByText("bot · ops 请求设置门铃")).toHaveCount(0, { timeout: 45_000 });
  } finally {
    await app.close();
    server.close();
  }
});

test("an app just updated finds the previous aided, which keeps no doorbells; once that is restarted, the agent's page has them", async () => {
  test.skip(onWindows, "its proxy listens on a Unix socket");
  // The daemon through a proxy: first as the previous version (no
  // ListWakes), then, its connections dropped as a restart drops them, as
  // itself.
  let previous = true;
  const proxy = http.createServer((req, res) => {
    if (previous && req.url?.endsWith("/ListWakes")) {
      res.writeHead(404, { "content-type": "application/json" });
      res.end(JSON.stringify({ code: "unimplemented", message: "not in this version" }));
      return;
    }
    const up = http.request({ socketPath: fixture.socket, path: req.url, method: req.method, headers: req.headers }, (r) => {
      res.writeHead(r.statusCode ?? 502, r.headers);
      r.pipe(res);
    });
    up.on("error", () => res.destroy());
    res.on("close", () => up.destroy());
    req.pipe(up);
  });
  const socket = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "hmw-")), "d.sock");
  await new Promise<void>((r) => proxy.listen(socket, r));
  const { app, page } = await launch(socket);
  // The bot has a doorbell (kept though nothing answers its webhook).
  const bot = (await api<{ clients: { clientId: string; label: string }[] }>(page, "ListClients")).clients.find((c) => c.label === "bot")!.clientId;
  await api(page, "SetWake", { clientId: bot, url: "http://127.0.0.1:9/hook", keep: true });
  try {
    const settings = await openSettings(app, page);
    await nav(settings, "授权").click();
    const grants = page_(settings, "授权");
    await grants.getByRole("list", { name: "授权" }).getByRole("button", { name: /bot/ }).click();
    await expect(grants.getByRole("button", { name: "修改范围…" })).toBeVisible();
    await expect(grants.getByRole("list", { name: "新消息提醒" })).toHaveCount(0);

    previous = false;
    proxy.closeAllConnections();
    await expect(grants.getByRole("list", { name: "新消息提醒" }).getByRole("button", { name: /叫醒 bot/ })).toBeVisible();
  } finally {
    await api(page, "ClearWake", { clientId: bot }).catch(() => {});
    await app.close();
    proxy.close();
  }
});

test("settings 机器 opens this Mac: its sharing, its agents each opening a page that links to its bot's settings; rename, pause and resume it", async () => {
  const { app, page } = await launch();
  const settings = await openSettings(app, page, "machines");
  await expect(nav(settings, "机器")).toHaveAttribute("aria-current", "page");
  const panel = page_(settings, "机器");
  const mac = panel.getByRole("list", { name: "机器" }).getByRole("button", { name: /^owner-mac/ });
  await expect(mac).toContainText(thisComputer);
  await snap(settings, "settings-machines");
  await mac.click();
  await expect(panel.getByRole("switch", { name: "安全可信地共享本机 Agent" })).toHaveAttribute("aria-checked", "true");
  await expect(panel).toContainText(/\d+ 个进行中/);
  await expect(panel.locator(".set-acts").getByRole("button", { name: "移除…" })).toHaveCount(0); // not this Mac

  // The agents as the first run shows them, each opening its page.
  const agents = panel.getByRole("list", { name: "编码 Agent" });
  const gemini = agents.getByRole("listitem", { name: "Gemini CLI" });
  // Its one state is the connections' (工单 #53), the same words as everywhere; a row under it only when it says more
  // than that state and when it was checked (工单 #193: no row holding only 「刚刚检测」).
  await expect(gemini).toContainText("可以用", { timeout: 30_000 });
  await expect(agents).not.toContainText("正在检查…", { timeout: 30_000 });
  await expect(gemini.locator(".ag-conn")).toHaveCount(0);
  await expect(gemini.getByText(/检测$/)).toHaveCount(0);
  await snap(settings, "settings-machine");
  await gemini.getByRole("button", { name: /^Gemini CLI/ }).click();
  const page2 = panel.getByRole("region", { name: "Gemini CLI" });
  // Its model, projects, pausing and hiding have one home, its bot's settings (工单 #193): this page links there.
  const home = page2.getByRole("button", { name: "在 Gemini CLI 设置里改" });
  await expect(home).toBeVisible();
  for (const name of ["添加项目…", "暂停", "从列表中隐藏"]) await expect(page2.getByRole("button", { name, exact: true })).toHaveCount(0);
  await expect(page2.getByRole("group", { name: "demo" })).toHaveCount(0);
  await snap(settings, "settings-machine-agent");
  // ‹ goes back to the machine, not to the list of machines.
  await settings.getByRole("button", { name: "返回owner-mac" }).click();
  await expect(agents).toBeVisible();

  // A project of an agent not installed here shows after the agents, and can be removed.
  const missing = await panel.getByRole("list", { name: "没有安装的 Agent" }).getByRole("listitem").first().getAttribute("aria-label");
  const id = codingAgentIds.find((x) => codingAgentTitle(x) === missing);
  if (id) {
    const st = await api<{ localMachineId: string }>(settings, "GetStatus");
    await api(settings, "AddProject", { machineId: st.localMachineId, projectId: `left-${process.pid}`, path: gitRepo(`left-${process.pid}`), agents: [id] });
    const left = panel.getByRole("list", { name: "其他项目 · 给没有安装的 Agent" }).getByRole("group", { name: `left-${process.pid}` });
    await expect(left).toContainText(missing!, { timeout: 30_000 });
    await expect(agents.getByRole("group", { name: `left-${process.pid}` })).toHaveCount(0);
    await answerMenu(app, "remove");
    await left.getByRole("button", { name: "更多" }).click();
    // Removing asks in its row first (工单 #291 #13).
    await left.getByRole("group", { name: /^从 Aide 移除/ }).getByRole("button", { name: "移除", exact: true }).click();
    await expect(left).toHaveCount(0);
  }

  const rename = async (from: string, to: string) => {
    await panel.getByRole("button", { name: "改名…" }).click();
    const dialog = settings.getByRole("dialog", { name: "给这台机器改名" });
    const field = dialog.getByRole("textbox", { name: "机器名" });
    await expect(field).toHaveValue(from);
    await snap(settings, "settings-machines-rename");
    // A name with nothing usable is said before saving, and cannot be saved;
    // one partly usable shows what it will be saved as.
    const button = dialog.getByRole("button", { name: "改名" });
    await field.fill("我的电脑");
    await expect(dialog).toContainText("名字里没有字母或数字");
    await expect(button).toBeDisabled();
    await field.press("Enter");
    await expect(dialog).toBeVisible();
    await field.fill(`办公室 ${to}`);
    await expect(dialog).toContainText(`将保存为「${to}」`);
    await expect(button).toBeEnabled();
    await field.fill(to);
    await expect(dialog.locator(".sheet-note")).toHaveCount(0);
    await field.press("Enter");
    await expect(dialog).toBeHidden();
    await expect(panel.locator(".dhero")).toContainText(to);
  };
  await rename("owner-mac", "studio-mac");
  await rename("studio-mac", "owner-mac");

  const pause = panel.getByRole("switch", { name: "暂停接受新任务" });
  await pause.click();
  await expect(pause).toHaveAttribute("aria-checked", "true");
  await expect(settings.getByRole("status")).toContainText("「owner-mac」暂停接受新任务");
  await snap(settings, "settings-machines-paused");
  await settings.getByRole("button", { name: "返回机器" }).click();
  await expect(mac).toContainText("已暂停");
  await mac.click();
  await pause.click();
  await expect(pause).toHaveAttribute("aria-checked", "false");

  // The link: the settings window goes, the main window shows the bot's settings, where its projects are.
  await agents.getByRole("listitem", { name: "Gemini CLI" }).getByRole("button", { name: /^Gemini CLI/ }).click();
  await Promise.all([settings.waitForEvent("close"), page2.getByRole("button", { name: "在 Gemini CLI 设置里改" }).click()]);
  const bot = page.getByRole("region", { name: "Gemini CLI 的设置" });
  const projectsHere = bot.getByRole("region", { name: "项目", exact: true });
  await expect(projectsHere.getByRole("group", { name: "demo" })).toBeVisible({ timeout: 30_000 });
  // A folder picked under Gemini CLI is its project; taken from it, it goes.
  const repo = gitRepo(`app-${process.pid}`);
  await pickAnswers(app, repo);
  // Drawn as a text link, it takes the pointing hand, as links do.
  expect(await projectsHere.getByRole("button", { name: "添加项目…" }).evaluate((el) => getComputedStyle(el).cursor)).toBe("pointer");
  await projectsHere.getByRole("button", { name: "添加项目…" }).click();
  const project = projectsHere.getByRole("group", { name: `app-${process.pid}` });
  await expect(project).toContainText(repo);
  await expect(project).toContainText("每个任务一份副本");
  expect((await projects(page)).find((p) => p.path === repo)?.agents).toEqual(["gemini"]);
  await answerMenu(app, "remove");
  await project.getByRole("button", { name: "更多" }).click();
  // Removing asks in its row first (工单 #291 #13).
  await project.getByRole("group", { name: /^从 Aide 移除/ }).getByRole("button", { name: "移除", exact: true }).click();
  await expect(project).toHaveCount(0);
  expect((await projects(page)).some((p) => p.path === repo)).toBe(false);
  await app.close();
});

test("Codex's bot settings set the model, effort and speed its sessions run with, its own until set, for Aide only", async () => {
  test.skip(onWindows, "the fixture's Codex is a shell script");
  const { app, page } = await launch();
  // Its defaults' one home is its bot's settings (工单 #193); the machine's list says what is set.
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^Codex/ }).first().click({ timeout: 30_000 });
  await page.getByRole("region", { name: /^Codex/ }).locator(".bot-head").getByRole("button", { name: "设置", exact: true }).click();
  const bot = page.getByRole("region", { name: "Codex 的设置" });
  const row = (name: string) => bot.getByRole("group", { name, exact: true });
  // Each follows Codex, saying what that is.
  await expect(row("模型")).toContainText("跟随 Codex（GPT-Fake-Big）");
  await expect(row("推理强度")).toContainText("跟随 Codex（高）");
  await expect(row("速度")).toContainText("跟随 Codex（标准）");
  await snap(page, "settings-agent");

  // Each row's button opens the choices for that row alone, Codex's own first.
  const pick = async (name: string, id: string) => {
    await app.evaluate(({ ipcMain }, id) => {
      ipcMain.removeHandler("popup-menu");
      ipcMain.handle("popup-menu", (_e, items: { label?: string; checked?: boolean }[]) => {
        (globalThis as unknown as { shown: unknown }).shown = items.map((i) => (i.checked ? "✓ " : "") + i.label);
        return id;
      });
    }, id);
    await row(name).getByRole("button").click();
    return app.evaluate(() => (globalThis as unknown as { shown: unknown }).shown);
  };
  expect(await pick("模型", "gpt-fake-small")).toEqual(["✓ 跟随 Codex（GPT-Fake-Big）", "GPT-Fake-Big · gpt-fake-big", "GPT-Fake-Small · gpt-fake-small"]);
  await expect(row("模型")).toHaveText("模型GPT-Fake-Small");
  expect(await pick("推理强度", "low")).toEqual(["✓ 跟随 Codex（高）", "低", "高"]);
  expect(await pick("速度", "2")).toEqual(["✓ 跟随 Codex（标准）", "标准", "快速"]);
  await expect(row("推理强度")).toHaveText("推理强度低");
  await expect(row("速度")).toHaveText("速度快速");
  await snap(page, "settings-agent-set");
  const codexStatus = async () => {
    const r = await api<{ machines?: { status?: { agents?: { name: string; defaults?: object }[] } }[] }>(page, "ListMachines");
    return r.machines?.[0]?.status?.agents?.find((a) => a.name === "codex");
  };
  expect((await codexStatus())?.defaults).toEqual({ agent: "codex", project: "demo", model: "gpt-fake-small", effort: "low", speed: "AGENT_SPEED_FAST" });
  // The machine's list says what is set.
  const settings = await openSettings(app, page, "machines");
  const panel = page_(settings, "机器");
  await panel.getByRole("list", { name: "机器" }).getByRole("button", { name: /^owner-mac/ }).click();
  const codex = panel.getByRole("list", { name: "编码 Agent" }).getByRole("listitem", { name: "Codex" });
  await expect(codex).toContainText("GPT-Fake-Small · 低 · 快速", { timeout: 30_000 });

  // Back to Codex's own, one by one: the list says nothing more.
  expect(await pick("模型", "")).toContain("✓ GPT-Fake-Small · gpt-fake-small");
  await pick("推理强度", "");
  await pick("速度", "0");
  await expect(row("模型")).toContainText("跟随 Codex（GPT-Fake-Big）");
  await expect(row("速度")).toContainText("跟随 Codex（标准）");
  expect((await codexStatus())?.defaults).toEqual({ agent: "codex", project: "demo" });
  await expect(codex).not.toContainText("GPT-Fake");
  await app.close();
});

test("settings 账号与设备 shows the identity, the devices logged in, the account and, folded, the addresses", async () => {
  const { app, page } = await launch();
  const status = await page.evaluate(() =>
    fetch("app://aide/api/aide.local.v1.LocalService/GetStatus", { method: "POST", headers: { "content-type": "application/json" }, body: "{}" }).then((r) => r.json()),
  );
  const settings = await openSettings(app, page, "account");
  const panel = page_(settings, "账号与设备");
  const devices = panel.getByRole("list", { name: "你的设备" });
  await expect(devices).toContainText("test-mac");
  await expect(devices).toContainText(thisComputer);
  await expect(devices.getByRole("button", { name: "登出" })).toHaveCount(0); // never itself
  await expect(panel).toContainText(`账号 ${status.account}`);
  await expect(panel).not.toContainText(status.ownerId);
  await snap(settings, "settings-account");

  await devices.getByRole("button", { name: "添加设备…" }).click();
  await expect(settings.getByRole("dialog", { name: "添加设备" })).toBeVisible();
  await settings.keyboard.press("Escape");
  await expect(settings.getByRole("dialog")).toHaveCount(0);

  await panel.getByRole("button", { name: "高级" }).click();
  await expect(panel).toContainText(status.ownerId);
  await expect(panel).toContainText("已连接");
  await expect(panel).toContainText(`aided login ${status.relayUrl} --account ${status.account}`);
  await expect(panel).toContainText(`aide auth login ${status.relayUrl} --account ${status.account}`);
  await panel.getByRole("button", { name: sys("拷贝身份 ID", "复制身份 ID") }).click();
  await expect(settings.getByRole("status")).toContainText(sys("已拷贝", "已复制"));
  expect(await app.evaluate(({ clipboard }) => clipboard.readText())).toBe(status.ownerId);
  // This server's MCP address, with its key in it.
  expect(status.mcpUrl).toMatch(/\/mcp\/[0-9a-z]{26}$/);
  await panel.getByRole("button", { name: sys("拷贝MCP 地址", "复制MCP 地址") }).click();
  await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toBe(status.mcpUrl);
  await snap(settings, "settings-account-advanced");

  // Still logged in: signing out only explains how.
  await panel.getByRole("button", { name: "退出登录…" }).click();
  const dialog = settings.getByRole("dialog", { name: "让这台电脑退出登录？" });
  await expect(dialog).toContainText("请在你的另一台设备上");
  await dialog.getByRole("button", { name: "好" }).click();
  await expect(dialog).toBeHidden();

  // Another page opens in the same window; the old 可信设备 page's link lands here too.
  await page.evaluate(() => window.aide?.openSettings("general"));
  await expect(nav(settings, "通用")).toHaveAttribute("aria-current", "page");
  await page.evaluate(() => window.aide?.openSettings("devices"));
  await expect(nav(settings, "账号与设备")).toHaveAttribute("aria-current", "page");
  expect(app.windows()).toHaveLength(2);
  // Escape closes the window, which can go before the key press reports back.
  await Promise.all([settings.waitForEvent("close"), settings.keyboard.down("Escape").catch(() => {})]);
  expect(app.windows()).toHaveLength(1);
  await app.close();
});

test("通用's 外观 follows the system, or keeps every window light or dark, also next time", async () => {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), "hmdesk-"));
  let { app, page } = await launch(undefined, { profile, systemColors: true });
  const dark = (p: Page) => p.evaluate(() => matchMedia("(prefers-color-scheme: dark)").matches);
  const source = () => app.evaluate(({ nativeTheme }) => nativeTheme.themeSource);
  let settings = await openSettings(app, page, "general");
  const appearance = () => page_(settings, "通用").getByRole("button", { name: "外观" });
  await expect(appearance()).toHaveText("跟随系统");
  expect(await source()).toBe("system");

  await pick(appearance(), "深色");
  await expect(appearance()).toHaveText("深色");
  await expect.poll(() => dark(page)).toBe(true);
  await expect.poll(() => dark(settings)).toBe(true);
  await snap(settings, "settings-appearance-dark");
  await pick(appearance(), "浅色");
  await expect.poll(() => dark(page)).toBe(false);
  await expect.poll(() => dark(settings)).toBe(false);

  // Kept for next time, from the start.
  await app.close();
  ({ app, page } = await launch(undefined, { profile, systemColors: true }));
  expect(await source()).toBe("light");
  expect(await dark(page)).toBe(false);
  settings = await openSettings(app, page, "general");
  await expect(appearance()).toHaveText("浅色");
  await pick(appearance(), "跟随系统");
  await expect.poll(source).toBe("system");
  await app.close();
});

test("通用's 配额耗尽恢复策略: its machine and agent in the app's pickers, the risk in orange, the acknowledgement a round check on a line of its own; the CLI import's head clear of its list", async () => {
  // 工单 #270 §3: full-width native selects squeezed their titles to a character a line; §7: 重新扫描 sat on the list.
  const { app, page } = await launch();
  try {
    const settings = await openSettings(app, page, "general");
    const general = page_(settings, "通用");
    await expect(general.locator("select, input[type=checkbox]")).toHaveCount(0);
    const machine = general.getByRole("button", { name: "目标机器" });
    await machine.scrollIntoViewIfNeeded();
    for (const p of [machine, general.getByRole("button", { name: "编码引擎" })]) {
      await expect(p).toHaveAttribute("aria-haspopup", "menu");
      expect(Math.round((await p.boundingBox())!.width)).toBe(200);
    }
    expect((await general.getByText("目标机器", { exact: true }).boundingBox())!.height).toBeLessThan(24);

    const risk = general.getByText("风险提示：多账号自动切号可能违反上游服务条款并带来封号风险，默认关闭。");
    const [color, orange] = await risk.evaluate((el) => {
      const probe = document.createElement("span");
      probe.style.color = "var(--orange-t)";
      el.after(probe);
      const want = getComputedStyle(probe).color;
      probe.remove();
      return [getComputedStyle(el).color, want];
    });
    expect(color).toBe(orange);

    // Acknowledged, by its words or its check, the switch may be turned on; not, it may not.
    const ack = general.getByRole("checkbox", { name: "我已知晓并自愿承担多账号自动切换的条款与封号风险" });
    const autoSwitch = general.getByRole("switch", { name: "多账号自动切换" });
    await expect(ack).toHaveAttribute("aria-checked", "false");
    await expect(autoSwitch).toBeDisabled();
    const words = general.getByText("我已知晓并自愿承担多账号自动切换的条款与封号风险", { exact: true });
    expect((await words.boundingBox())!.height).toBeLessThan(24);
    await words.click();
    await expect(ack).toHaveAttribute("aria-checked", "true");
    await expect(autoSwitch).toBeEnabled();
    await ack.click();
    await expect(ack).toHaveAttribute("aria-checked", "false");
    await expect(autoSwitch).toBeDisabled();

    const cliBar = general.locator(".ops-bar").filter({ hasText: "终端 CLI 会话导入" });
    await cliBar.scrollIntoViewIfNeeded();
    const [bar, list] = await Promise.all([cliBar.boundingBox(), cliBar.locator("xpath=following-sibling::div[1]").boundingBox()]);
    expect(Math.round(list!.y - (bar!.y + bar!.height))).toBe(8);
    await snap(settings, "270-quota");
  } finally {
    await app.close();
  }
});
