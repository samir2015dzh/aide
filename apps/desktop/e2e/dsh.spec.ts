import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { fixture, launch, snap, pick } from "./app";

// DSH's own sessions, on DSH's bot page (工单 #76) › taking one over (docs/dsh-takeover.md): read only until the owner turns 接管 on
// for it (asked first, with what it means); then a message goes to DSH through the Aide plugin
// (here the real plugin in a stand-in DSH Host, which writes it into the session as DSH would) and
// comes back marked as sent from Aide. With DSH Desktop gone, the send fails saying so and the
// text stays. Off again, read only. With no session of DSH's found, the page names the DSH home it read.

test.describe.configure({ timeout: 120_000 });

test("taking over a DSH session: off by default, asked, a message through the plugin, DSH Desktop gone, off again", async () => {
  const { app, page } = await launch();
  await page.getByRole("region", { name: "Bot" }).getByRole("button", { name: /^DSH/ }).first().click({ timeout: 30_000 });
  const bot = page.getByRole("region", { name: /^DSH/ });
  await bot.getByRole("button", { name: /全部对话/ }).click();
  const list = bot.getByRole("region", { name: "它自己的会话" });
  await list.getByRole("button", { name: /看一下 README/ }).click({ timeout: 30_000 });
  await expect(page.getByText("README 写的是安装步骤。")).toBeVisible();
  // Markdown renders cleanly as HTML (not raw ## / ` / **) and user messages use UserBubble.
  await expect(page.locator(".dsh-col .md h2")).toHaveText("安装说明");
  await expect(page.locator(".dsh-col .md code")).toHaveText("pnpm install");
  await expect(page.locator(".dsh-col .md strong")).toHaveText("无需额外配置");
  await expect(page.locator(".dsh-msg.user .um .bub").filter({ hasText: "看一下 README" })).toBeVisible();
  await expect(page.locator(".dsh-dock .composer-box")).toBeVisible();

  // Read only: the switch is off, in the message area, whose box is there but can't be written in
  // (the owner's ruling, 2026-11-21: the area never disappears, the switch is beside sending).
  const takeover = page.getByRole("switch", { name: "接管" });
  await expect(takeover).toHaveAttribute("aria-checked", "false");
  const box = page.getByRole("textbox", { name: "给 DSH 的消息" });
  await expect(box).toBeDisabled();
  await expect(box).toHaveAttribute("placeholder", "开启接管后可向此会话发送消息");
  await expect(page.locator(".dsh-head").getByRole("switch")).toHaveCount(0);
  // The context strip under the header says it (统一稿 B): its folder, 只读 until taken over; not running, no run bar.
  const strip = page.locator(".own-session .ctx-strip");
  await expect(strip.locator(".ctx-tag")).toHaveText("只读");
  await expect(page.locator(".own-session .runbar")).toHaveCount(0);

  // Turning it on asks first; Cancel leaves it off.
  await takeover.click();
  const ask = page.getByRole("dialog", { name: "开启接管？" });
  await expect(ask).toContainText("会话正在运行时，可以选插话（进当前这一轮）或排队（等这一轮跑完）");
  await ask.getByRole("button", { name: "取消" }).click();
  await expect(takeover).toHaveAttribute("aria-checked", "false");
  await takeover.click();
  await expect(takeover).toHaveAttribute("aria-checked", "false"); // until confirmed
  await snap(page, "dsh-takeover-ask");
  await ask.getByRole("button", { name: "开启接管" }).click();
  await expect(takeover).toHaveAttribute("aria-checked", "true");
  await expect(strip.locator(".ctx-tag")).toHaveText("接管中");

  // The plugin runs: a message goes, and comes back in the conversation marked as from Aide.
  await expect(box).toBeEnabled();
  await expect(page.getByText("DSH Desktop 里还没有 Aide 插件")).toHaveCount(0);
  // What the session goes on with: DSH's models and permission presets, as the plugin lists them; a model's efforts in
  // a control of their own (工单 #226), never a model row each.
  const model = page.getByRole("button", { name: "模型", exact: true });
  const perm = page.getByRole("button", { name: "权限", exact: true });
  await expect(model).toBeVisible({ timeout: 30_000 });
  await expect(model).toHaveClass(/\bchip\b/);
  await expect(perm).toHaveClass(/\bchip\b/);
  await model.click();
  // One row a model (and 保持不变 where the session names none it runs).
  await expect(page.getByRole("menuitemradio", { name: /^DeepSeek · / })).toHaveCount(2);
  await expect(page.getByRole("menuitemradio", { name: /· (high|low|高|低)/ })).toHaveCount(0);
  await page.getByRole("menuitemradio", { name: "DeepSeek · DeepSeek V4" }).click();
  const effort = page.getByRole("button", { name: "推理强度", exact: true });
  await expect(effort).toHaveClass(/\bchip\b/);
  await pick(effort, "高");
  await pick(perm, /^Auto review/);
  await snap(page, "dsh-takeover-picks");
  // Shift+Enter is a new line; Enter sends, as chat apps do.
  await box.fill("接着把测试");
  await box.press("Shift+Enter");
  await expect(box).toHaveValue("接着把测试\n");
  await box.fill("接着把测试补上");
  await box.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "已发送。" })).toBeVisible({ timeout: 30_000 });
  const actions = fs.readFileSync(fixture.dshLog! + ".actions", "utf8");
  expect(actions).toContain('"reasoningEffort":"high"');
  expect(actions).toContain('"/permission auto"');
  await expect(box).toHaveValue("");
  const sent = page.locator(".dsh-msg.user").filter({ hasText: "接着把测试补上" });
  await expect(sent).toBeVisible({ timeout: 30_000 });
  await expect(sent).toContainText("经 Aide 发送");
  await expect(page.locator(".dsh-msg.user").filter({ hasText: "看一下 README" })).not.toContainText("经 Aide 发送");
  await snap(page, "dsh-takeover-sent");

  // Files, as in any session's box (工单 #315): + picks a picture and a file, which go with the words; DSH gets the
  // picture itself and the file by where it was saved on that computer; read back, they are the message's files.
  const composer = page.locator(".dsh-dock .composer");
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  await composer.getByRole("button", { name: "更多", exact: true }).click();
  for (const name of ["图片", "文件", "音频"]) await expect(page.getByRole("menuitem", { name: new RegExp(`^${name}`) })).toBeVisible();
  await page.keyboard.press("Escape");
  await composer.locator('input[data-attach="image"]').setInputFiles({ name: "截图 1.png", mimeType: "image/png", buffer: png });
  await composer.locator('input[data-attach="file"]').setInputFiles({ name: "清单.txt", mimeType: "text/plain", buffer: Buffer.from("一\n二\n") });
  await expect(composer.getByRole("list", { name: "已附上" }).getByRole("listitem")).toHaveCount(2);
  await box.fill("按这张图改");
  await snap(page, "315-dsh-files-picked");
  await box.press("Enter");
  const withFiles = page.locator(".dsh-msg.user").filter({ hasText: "按这张图改" });
  await expect(withFiles).toContainText("清单.txt", { timeout: 30_000 });
  await expect(withFiles).toContainText("截图 1.png");
  await expect(withFiles).not.toContainText("[Aide]");
  await expect(withFiles).not.toContainText("[image]");
  await expect(composer.locator(".composer-file")).toHaveCount(0);
  await snap(page, "315-dsh-files-sent");
  const got = fs.readFileSync(fixture.dshLog!, "utf8").trim().split("\n").map((l) => JSON.parse(l)).findLast((e) => e.type === "user/message").data.content as { type: string; text?: string; data?: string }[];
  expect(got.map((c) => c.type)).toEqual(["text", "image"]);
  expect(got[1].data).toBe(png.toString("base64"));
  expect(fs.readFileSync(/^- (.*清单\.txt) \(/m.exec(got[0].text!)![1], "utf8")).toBe("一\n二\n");
  // A file alone is a message; too many are not taken, and why is said under the box.
  await composer.locator('input[data-attach="file"]').setInputFiles({ name: "补充.txt", mimeType: "text/plain", buffer: Buffer.from("x") });
  await box.press("Enter");
  await expect(page.locator(".dsh-msg.user").filter({ hasText: "补充.txt" })).toBeVisible({ timeout: 30_000 });
  await composer.locator('input[data-attach="file"]').setInputFiles(Array.from({ length: 21 }, (_, i) => ({ name: `f${i}.txt`, mimeType: "text/plain", buffer: Buffer.from(`${i}`) })));
  await expect(composer.getByRole("alert")).toContainText("20");
  for (let n = 20; n > 0; n--) await composer.locator(".composer-file-x").first().click();
  await expect(composer.locator(".composer-file")).toHaveCount(0);

  // While a turn runs, a message goes into it or waits, as the owner chooses; what waits is shown under the conversation,
  // to change, send now or take back, and stays when the turn is stopped.
  const busy = fixture.dshLog! + ".busy";
  fs.writeFileSync(busy, "");
  const runbar = page.locator(".own-session .runbar");
  await expect(runbar).toHaveText(/^运行中(?!.*排在)/, { timeout: 40_000 });
  const way = composer.getByRole("radiogroup", { name: "这条消息怎么送" });
  await expect(way.getByRole("radio", { name: "插话" })).toHaveAttribute("aria-checked", "true");
  const waits = page.getByTestId("dsh-waiting").locator(".outbox-item");
  await box.fill("先别动数据库");
  await composer.getByRole("button", { name: "插话发送" }).click();
  await expect(waits.filter({ hasText: "先别动数据库" })).toContainText("已插话", { timeout: 30_000 });
  await way.getByRole("radio", { name: "排队" }).click();
  for (const words of ["跑完发个版", "再写更新说明", "顺手清理分支"]) {
    await box.fill(words);
    await composer.getByRole("button", { name: "排队发送" }).click();
    await expect(waits.filter({ hasText: words })).toContainText("排队中", { timeout: 30_000 });
    await expect(waits.filter({ hasText: words })).toHaveCount(1);
  }
  await snap(page, "dsh-takeover-queue");
  await waits.filter({ hasText: "跑完发个版" }).getByRole("button", { name: "修改" }).click();
  await page.getByRole("textbox", { name: "修改排队的消息" }).fill("跑完先别发版");
  await page.getByRole("button", { name: "保存" }).click();
  await expect(waits.filter({ hasText: "跑完先别发版" })).toBeVisible();
  await expect(page.getByText("跑完发个版", { exact: true })).toHaveCount(0);
  await waits.filter({ hasText: "再写更新说明" }).getByRole("button", { name: "删除" }).click();
  await expect(page.getByText("再写更新说明")).toHaveCount(0);
  await waits.filter({ hasText: "顺手清理分支" }).getByRole("button", { name: "直接发送" }).click();
  await expect(waits.filter({ hasText: "顺手清理分支" })).toContainText("已插话");
  await runbar.getByRole("button", { name: "打断" }).click();
  // No turn left to go into: those steered in wait too.
  for (const words of ["先别动数据库", "跑完先别发版"]) await expect(waits.filter({ hasText: words })).toContainText("等待中", { timeout: 30_000 });
  await expect(runbar).toHaveCount(0);
  await snap(page, "dsh-takeover-queue-held");
  await waits.filter({ hasText: "跑完先别发版" }).getByRole("button", { name: "直接发送" }).click();
  for (const words of ["先别动数据库", "顺手清理分支", "跑完先别发版"]) await expect(page.locator(".dsh-msg.user").filter({ hasText: words })).toHaveCount(1, { timeout: 30_000 });
  await expect(page.getByTestId("dsh-waiting")).toHaveCount(0);
  await expect(page.locator(".dsh-msg.user").filter({ hasText: "再写更新说明" })).toHaveCount(0);

  // DSH Desktop quits: the send says what to do, nothing goes, the text stays.
  process.kill(fixture.dshHost!, "SIGKILL");
  await box.fill("再看一下 CI");
  await page.getByRole("button", { name: "发送" }).click();
  await expect(page.getByRole("alert")).toContainText("没有发出去：", { timeout: 30_000 });
  await expect(page.getByRole("alert")).toContainText("does not answer");
  await expect(box).toHaveValue("再看一下 CI");
  await expect(page.getByRole("status").filter({ hasText: /DSH Desktop 里的 Aide 插件没有响应，发不了消息。|DSH Desktop 没开，发不了消息/ })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole("button", { name: "发送" })).toBeDisabled();
  await snap(page, "dsh-takeover-gone");

  // Never installed (no rendezvous): one press hands it to DSH (工单 #59), which installs it in a task of its own
  // and reports with `aided dsh-bridge report`; the page says how it went, DSH's reason as DSH wrote it.
  fs.rmSync(path.join(fixture.dshHome!, "aide-bridge", "bridge.json"));
  await expect(page.getByRole("status").filter({ hasText: "DSH Desktop 里还没有 Aide 插件，发不了消息。" })).toBeVisible({ timeout: 30_000 });
  const install = page.getByRole("region", { name: "安装 Aide 插件" });
  await install.getByRole("button", { name: "让 DSH 装好它" }).click();
  await expect(install.getByRole("button", { name: "看安装任务" })).toBeVisible({ timeout: 30_000 });
  const record = JSON.parse(fs.readFileSync(path.join(fixture.dshHome!, "aide-bridge", "install.json"), "utf8"));
  expect(record.package.endsWith(".tgz")).toBe(true);
  expect(fs.statSync(record.package).size).toBeGreaterThan(0);
  // DSH's report, as `aided dsh-bridge report --failed --reason …` writes it.
  fs.writeFileSync(
    path.join(fixture.dshHome!, "aide-bridge", "install-report.json"),
    JSON.stringify({ ok: false, reason: "另一个插件的常驻连接器正在运行 profile 里的程序，替换不了它的目录", at: new Date().toISOString() }),
  );
  await expect(install.getByRole("status")).toContainText("DSH 没装成功：另一个插件的常驻连接器正在运行 profile 里的程序", { timeout: 30_000 });
  await expect(install.getByRole("button", { name: "再让 DSH 试一次" })).toBeVisible();
  // The way by hand stays, folded: preparing backs up DSH's configuration and shows the package.
  await install.getByText("DSH 装不了时：手动安装").click();
  await expect(install).toContainText("在 DSH Desktop 的「插件」页，从文件或路径安装：");
  const pkg = (await install.locator(".dsh-path .mono").textContent()) ?? "";
  expect(pkg).toBe(record.package);
  await snap(page, "dsh-takeover-install");

  // Off again: read only, the box still there.
  await takeover.click();
  await expect(takeover).toHaveAttribute("aria-checked", "false");
  await expect(box).toBeDisabled();

  // Turns that did not end on their own (工单 #171), in DSH's words: one stopped, one cut short by DSH's process
  // exiting and carried on after it started again; neither is an internal error.
  await bot.getByRole("button", { name: "返回对话" }).click();
  if (!(await list.isVisible())) await bot.getByRole("button", { name: /全部对话/ }).click();
  await list.getByRole("button", { name: /跑一遍全部测试/ }).click({ timeout: 30_000 });
  await expect(page.getByText("单测都过了。")).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(".dsh-msg.end").filter({ hasText: "这一轮已被打断。" })).toBeVisible();
  await expect(page.locator(".dsh-msg.end").filter({ hasText: "DSH 进程在这一轮完成前退出，这一轮已中止" })).toContainText("DSH 重新启动后接着做");
  await expect(page.getByText("出了个内部错误")).toHaveCount(0);
  await snap(page, "dsh-turns-stopped");

  // No session of DSH's found: its page says which DSH home it read, and how to point Aide at another.
  fs.rmSync(path.join(fixture.dshHome!, "sessions"), { recursive: true });
  await bot.getByRole("button", { name: "返回对话" }).click();
  if (!(await list.isVisible())) await bot.getByRole("button", { name: /全部对话/ }).click();
  await expect(list).toContainText("这里没有 DSH 自己的会话。", { timeout: 30_000 });
  await expect(list).toContainText("上读取的目录：");
  await expect(list.locator(".own-note .mono")).toHaveText(fixture.dshHome!);
  await expect(list).toContainText("DSH_HOME");
  await snap(page, "dsh-none-home");
  await app.close();
});
