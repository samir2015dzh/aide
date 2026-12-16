import { expect, test, type ElectronApplication } from "@playwright/test";
import { launch, sessionList, sys } from "./app";

// UI 普查: an action that failed says so with a warning, never with the check a done action's toast has.
test("a failed action's toast warns, red, as an alert; not a done action's check", async () => {
  const { app, page } = await launch();
  await expect(await sessionList(page)).toBeVisible();
  const command = (c: string) =>
    (app as ElectronApplication).evaluate((_, c) => (globalThis as unknown as { aideTest: { mainWindow(): { webContents: { send(ch: string, c: string): void } } } }).aideTest.mainWindow().webContents.send("command", c), c);

  // A doorbell's approval for a request there is no such of: opening it fails.
  await command("wake:no-such-request");
  const toast = page.locator(".toast");
  await expect(toast).toHaveClass(/\bfail\b/, { timeout: 30_000 });
  await expect(toast).toHaveAttribute("role", "alert");
  await expect(page.getByRole("alert")).toBeVisible();
  const icon = toast.locator("svg.ic").first(); // its tone icon; the close button has its own (工单 #291 #34)
  await expect(icon.locator("path")).toHaveCount(2);
  await expect(icon).toHaveCSS("color", await page.evaluate(() => {
    const probe = document.createElement("span");
    probe.style.color = "var(--red-t)";
    document.body.append(probe);
    const c = getComputedStyle(probe).color;
    probe.remove();
    return c;
  }));
  const green = await page.evaluate(() => {
    const probe = document.createElement("span");
    probe.style.color = "var(--green)";
    document.body.append(probe);
    const c = getComputedStyle(probe).color;
    probe.remove();
    return c;
  });
  await expect(icon).not.toHaveCSS("color", green);
  // It stays to be read, and its own button closes it (工单 #291 #34).
  await toast.getByRole("button", { name: "关闭提示" }).click();
  await expect(page.locator(".toast")).toHaveCount(0);

  // A done action's toast keeps its check, green.
  await command("addMachine");
  const sheet = page.getByRole("dialog");
  await sheet.getByRole("radiogroup", { name: "安装方式" }).getByRole("radio", { name: "终端命令" }).click();
  await sheet.getByRole("button", { name: sys("拷贝", "复制") }).click();
  await expect(page.locator(".toast")).toHaveText(sys("已拷贝", "已复制"));
  await expect(page.locator(".toast")).not.toHaveClass(/\bfail\b/);
  await expect(page.locator(".toast")).toHaveAttribute("role", "status");
  await expect(page.locator(".toast svg.ic").first()).toHaveCSS("color", green);
});
