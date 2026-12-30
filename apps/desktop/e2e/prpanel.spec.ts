import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fixture, launch, snap } from "./app";
import { sessionList } from "./sessions";

// A session's pull request (工单 #190, docs/pull-requests.md), in its settings: what the machine's own gh says of the
// session's branch (the world's fake gh: pull request #7 of 修登录页's branch, one check failed, one review comment;
// 开个 PR's branch has none), and the agent handed the failed checks, the chosen comments, or the job of opening a
// draft pull request, each as one message into the session.

async function open(page: Page, title: string) {
  await (await sessionList(page)).getByText(title, { exact: true }).click();
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
}

async function settings(page: Page) {
  const gear = page.getByRole("button", { name: "会话设置" });
  if ((await gear.getAttribute("aria-expanded")) !== "true") await gear.click();
  return page.getByRole("dialog", { name: "会话设置" });
}

/** The session's own messages, as stored (the queue's rows aside). */
const sent = (page: Page, text: string) => page.locator(".um .bub").filter({ hasText: text });

test("the pull request's failed checks first and its review comments, each handed to the agent in one message", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, "修登录页");
  const section = (await settings(page)).getByRole("complementary", { name: "更多" });
  // GitHub is asked only once the owner asks.
  const ghLog = () => {
    try {
      return fs.readFileSync(path.join(fixture.ghDir ?? "", "log"), "utf8");
    } catch {
      return "";
    }
  };
  expect(ghLog()).not.toContain(`pr view aide/${fixture.sessions["修登录页"]}`);
  await section.getByRole("button", { name: "查看拉取请求" }).click();
  await expect(section).toContainText("#7 Fix the login page", { timeout: 30_000 });
  await expect(section).toContainText("开放中 · 1 项检查失败 · 1 条评审意见");
  await snap(page, "190-section");

  await section.getByRole("button", { name: /#7 Fix the login page/ }).click();
  const panel = page.getByRole("dialog", { name: "拉取请求 #7" });
  await expect(panel).toContainText("要求修改");
  const checks = panel.getByRole("region", { name: "检查" }).getByRole("listitem");
  await expect(checks).toHaveCount(2);
  await expect(checks.first()).toContainText("unit-tests"); // failed first, though GitHub listed lint first
  await expect(checks.first()).toContainText("失败");
  await expect(checks.nth(1)).toContainText("lint");
  await expect(checks.nth(1)).toContainText("通过");
  const comments = panel.getByRole("region", { name: "评审意见" });
  await expect(comments).toContainText("alice");
  await expect(comments).toContainText("login.go:12");
  await expect(comments).toContainText("This returns before closing the file.");
  await expect(comments.getByRole("button", { name: /把选中的意见交给 Agent/ })).toBeDisabled();
  await snap(page, "190-panel");

  await panel.getByRole("button", { name: "交给 Agent 修" }).click();
  await expect(page.getByRole("status").filter({ hasText: "已交给 Agent" })).toBeVisible();
  await page.keyboard.press("Escape");
  const fix = sent(page, "unit-tests");
  await expect(fix).toHaveCount(1, { timeout: 30_000 });
  await expect(fix).toContainText("https://github.com/acme/widget/actions/runs/101/job/202");
  await expect(fix).toContainText("Do not disable, skip or delete tests");
  await expect(fix).not.toContainText('"lint"');
  await snap(page, "190-fix-sent");

  // The comment chosen, quoted with its file:line and link.
  await (await settings(page)).getByRole("complementary", { name: "更多" }).getByRole("button", { name: /#7 Fix the login page/ }).click();
  const again = page.getByRole("dialog", { name: "拉取请求 #7" });
  // Picked with the app's round check (工单 #270 §0.2), never a native checkbox; its words pick it too.
  await expect(again.locator("input[type=checkbox]")).toHaveCount(0);
  const pickIt = again.getByRole("checkbox", { name: "alice login.go:12" });
  await expect(pickIt).toHaveAttribute("aria-checked", "false");
  await again.getByText("login.go:12", { exact: true }).click();
  await expect(pickIt).toHaveAttribute("aria-checked", "true");
  await again.getByRole("button", { name: "把选中的意见交给 Agent 1" }).click();
  await page.keyboard.press("Escape");
  const review = sent(page, "login.go:12");
  await expect(review).toHaveCount(1, { timeout: 30_000 });
  await expect(review).toContainText("https://github.com/acme/widget/pull/7#discussion_r501");
  await expect(review).toContainText("> This returns before closing the file.");
  await expect(sent(page, "unit-tests")).toHaveCount(1);

  // gh was only asked to read.
  const asked = ghLog().trim().split("\n");
  expect(asked.length).toBeGreaterThan(0);
  for (const line of asked) expect(line).toMatch(/^(auth status --hostname github\.com|pr view aide\/\S+ --repo acme\/widget --json \S+|api -X GET repos\/acme\/widget\/pulls\/7\/(comments|reviews)\?per_page=100)$/);
  await app.close();
});

test("「让 Agent 开 PR」: the message shown to edit first; sending pushes the branch, then asks the agent for a draft", async () => {
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, "开个 PR");
  const branch = `aide/${fixture.sessions["开个 PR"]}`;
  const bare = path.join(fixture.github, "acme", "widget.git");
  const pushed = () => {
    try {
      return execFileSync("git", ["-C", bare, "rev-parse", "--verify", "--quiet", `refs/heads/${branch}`]).toString().trim() !== "";
    } catch {
      return false;
    }
  };
  expect(pushed()).toBe(false);
  const section = (await settings(page)).getByRole("complementary", { name: "更多" });
  await section.getByRole("button", { name: "查看拉取请求" }).click();
  await expect(section).toContainText("这个分支还没有拉取请求。", { timeout: 30_000 });
  await section.getByRole("button", { name: "让 Agent 开 PR" }).click();
  const sheet = page.getByRole("dialog", { name: "让 Agent 开拉取请求" });
  const text = sheet.getByRole("textbox", { name: "发给 Agent 的消息" });
  await expect(text).toHaveValue(new RegExp(`gh pr create --draft --head '${branch}' --base 'main'`));
  await text.press("Control+End");
  await text.pressSequentially("\n标题用中文。");
  await snap(page, "190-open-pr");
  expect(pushed()).toBe(false); // nothing pushed before the owner sends

  await sheet.getByRole("button", { name: "推送并发送" }).click();
  await expect(page.getByRole("status").filter({ hasText: `已推送 ${branch}` })).toBeVisible();
  expect(pushed()).toBe(true);
  await page.keyboard.press("Escape");
  const asked = sent(page, "gh pr create --draft");
  await expect(asked).toHaveCount(1, { timeout: 30_000 });
  await expect(asked).toContainText("标题用中文。");
  await snap(page, "190-open-pr-sent");
  await app.close();
});
