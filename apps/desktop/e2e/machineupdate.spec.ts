import { expect, test } from "@playwright/test";
import { fixture, launch, snap } from "./app";

// Updating Aide on another machine from this Mac (工单 #250): vps-1 runs one version as its service would, the next is out.
// Asked from its page, it installs, restarts and comes back on the new one, which its page reads back, nobody at vps-1.
// This Mac's own machine, run by hand here, says why it can't be updated from the app.

test.describe.configure({ timeout: 180_000 });

test("Aide on another machine: updated from its page, the new version read back; this Mac's says why not", async () => {
  const [old, now] = fixture.versions!;
  const { app, page } = await launch();
  try {
    const [settings] = await Promise.all([app.waitForEvent("window"), page.evaluate(() => window.aide?.openSettings("machines"))]);
    await settings.waitForLoadState();
    const panel = settings.getByRole("main", { name: "机器" });
    await panel.getByRole("list", { name: "机器" }).getByRole("button", { name: /^vps-1/ }).click();
    const aide = panel.getByRole("group", { name: "这台机器上的 Aide" });
    await expect(aide).toContainText(`Aide ${old}`);
    await expect(aide).toContainText("有任务在跑时等它们结束再更新");
    await snap(settings, "machine-update-before");
    await aide.getByRole("button", { name: "检查更新" }).click();
    await expect(aide).toContainText(`更新到 ${now}`);
    await expect(aide).toContainText(`已更新到 ${now}`, { timeout: 90_000 });
    await expect(aide).toContainText(`Aide ${now}`);
    await expect(panel).toContainText(`Aide ${now}`); // its head too
    await snap(settings, "machine-update-after");

    // This Mac's own: run by hand here, nothing would start a new version.
    await settings.getByRole("button", { name: "返回机器" }).click();
    await panel.getByRole("list", { name: "机器" }).getByRole("button", { name: /^owner-mac/ }).click();
    const own = panel.getByRole("group", { name: "这台机器上的 Aide" });
    await expect(own).toContainText("不是以服务方式运行");
    await expect(own.getByRole("button")).toHaveCount(0);
  } finally {
    await app.close();
  }
});
