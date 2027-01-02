import { expect, test } from "@playwright/test";
import { launch, snap } from "./app";

// Each computer's own switch for staying awake while an agent works there: on by itself; changed for this Mac, and for
// another machine through the relay, it is that machine's alone and still so when its page opens again.

test("each machine's settings keep its computer awake while agents work, or not", async () => {
  const { app, page } = await launch();
  const [settings] = await Promise.all([app.waitForEvent("window"), page.evaluate(() => window.aide?.openSettings("machines"))]);
  await settings.waitForLoadState();
  const panel = settings.getByRole("main", { name: "机器" });
  const row = panel.getByRole("switch", { name: "Agent 干活时不让电脑睡眠" });
  const open = (name: string) => panel.getByRole("list", { name: "机器" }).getByRole("button", { name: new RegExp(`^${name}`) }).click();
  const back = () => settings.getByRole("button", { name: "返回机器" }).click();
  const is = (on: boolean) => expect(row).toHaveAttribute("aria-checked", String(on), { timeout: 30_000 });

  for (const [name, other] of [["owner-mac", "work-mac"], ["work-mac", "owner-mac"]] as const) {
    await open(name);
    await is(true);
    await expect(panel).toContainText("屏幕照常熄灭");
    await row.scrollIntoViewIfNeeded();
    await snap(settings, `keepawake-${name}`);
    await row.click();
    await is(false);
    await back();
    await open(other);
    await is(true);
    await back();
    await open(name);
    await is(false);
    await row.click();
    await is(true);
    await back();
  }

  await open("owner-mac");
  await settings.emulateMedia({ colorScheme: "dark" });
  await row.scrollIntoViewIfNeeded();
  await snap(settings, "keepawake-dark");
  await app.close();
});
