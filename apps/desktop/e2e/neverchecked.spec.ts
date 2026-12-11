import { expect, test, type ElectronApplication, type Page } from "@playwright/test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { startDaemon, type Daemon } from "../perf/daemon";
import { launch } from "./app";

// UI 普查：从没检测过的 agent，Bot 页顶部另说一句「还没检测过」，不说「上次检测是从未检测」。
// The scripted world's agents carry no check time: each was never checked.

let daemon: Daemon;
let app: ElectronApplication;
let page: Page;

test.beforeAll(async () => {
  daemon = await startDaemon(path.join(fs.mkdtempSync(path.join(os.tmpdir(), "aide-never-")), "d.sock"));
  ({ app, page } = await launch(daemon.socket));
});

test.afterAll(async () => {
  await app?.close();
  await daemon?.close();
});

test("an agent never checked says so in a sentence of its own, never 「上次检测是从未检测」", async () => {
  const group = page.locator(".side-bots").getByRole("group", { name: "MacBook Pro" });
  await group.locator(".bot-row", { hasText: "Claude Code" }).click({ timeout: 30_000 });
  const head = page.locator(".bot-head");
  await expect(head).toContainText("还没检测过：「已登录 · 1.0.0」没确认过", { timeout: 30_000 });
  await expect(head).not.toContainText("上次检测是");
  await expect(head).not.toContainText("从未检测");
});
