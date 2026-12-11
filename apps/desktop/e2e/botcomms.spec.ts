import { expect, test } from "@playwright/test";
import { launch, snap } from "./app";
import { navTo } from "./sessions";

// Bot 通信 (工单 #257, #270 §5): the page's head is the overview's, its tabs the one segmented control (counts as badges), refresh an icon
// button, its filters the app's own Picker and round tick (no native select or checkbox), and the matrix one switch a
// direction: on allowed, off forbidden, kept by the machine. No sheet of blue primary buttons.
test("Bot 通信: the overview's head, the app's own controls, and the matrix as switches", async () => {
  const { page } = await launch();
  await navTo(page, /^Bot 通信/);
  const head = page.locator(".ws-head");
  await expect(head.getByRole("heading", { name: "Bot 通信与定向权限" })).toBeVisible();
  const tabs = head.getByRole("radiogroup", { name: "视图" });
  await expect(tabs).toHaveClass(/\bseg\b/);
  // Each count a gray badge in its segment, never "(12)" in the words (C 桌面分段).
  await expect(tabs.getByRole("radio", { name: /^通信台账/ })).toHaveAttribute("aria-checked", "true");
  await expect(tabs.getByRole("radio", { name: /^通信台账/ }).locator(".seg-n")).toHaveText(/^\d+$/);
  await expect(tabs).not.toContainText("(");
  const refresh = head.getByRole("button", { name: "刷新" });
  await expect(refresh).toHaveClass(/\btb\b/);
  await expect(page.locator(".ws-page select, .ws-page input[type=checkbox]")).toHaveCount(0);

  // The ledger's filters: a small Picker of the bots, and a round tick its words also tick.
  const body = page.locator(".ws-body");
  await body.getByRole("button", { name: "按 Bot 筛选" }).click();
  const menu = page.getByRole("menu", { name: "按 Bot 筛选" });
  await expect(menu.getByRole("menuitemradio", { name: "全部 Bot" })).toHaveAttribute("aria-checked", "true");
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  const cross = body.getByRole("checkbox", { name: "仅看跨机" });
  await expect(cross).toHaveAttribute("aria-checked", "false");
  await cross.click();
  await expect(cross).toHaveAttribute("aria-checked", "true");
  await body.locator(".cb-line span").filter({ hasText: "仅看跨机" }).click();
  await expect(cross).toHaveAttribute("aria-checked", "false");
  await expect(body.locator(".ws-card").first()).toBeVisible();
  await snap(page, "botcomms-ledger");

  const matrixTab = tabs.getByRole("radio", { name: /^权限矩阵/ });
  await matrixTab.click();
  await expect(matrixTab).toHaveAttribute("aria-checked", "true");
  await expect(matrixTab.locator(".seg-n")).toHaveText("0");
  await expect(matrixTab).toHaveAttribute("title", "0 项已禁用");
  const allowAll = body.getByRole("button", { name: "本机一键全部放行" });
  await expect(allowAll).toBeVisible();
  await expect(page.locator(".ws-page .btn.primary")).toHaveCount(0);
  const matrix = body.getByRole("table", { name: "权限矩阵" });
  await expect(matrix.locator("td.self").first()).toHaveText("—");
  const switches = matrix.getByRole("switch");
  await expect(switches.first()).toBeVisible();
  await expect(matrix.locator(".btn")).toHaveCount(0);
  await expect(matrix.locator('[role=switch][aria-checked="false"]')).toHaveCount(0);

  // Off forbids the direction, and the machine keeps it: refreshing reads it back. On allows it again.
  const one = switches.first();
  const name = (await one.getAttribute("aria-label"))!;
  expect(name).toContain(" → ");
  await one.click();
  await expect(page.getByRole("status").filter({ hasText: "已关闭该方向通信权限" })).toBeVisible();
  await expect(matrixTab.locator(".seg-n")).toHaveText("1");
  await refresh.click();
  await expect(matrix.getByRole("switch", { name, exact: true })).toHaveAttribute("aria-checked", "false");
  await snap(page, "botcomms-matrix");
  await matrix.getByRole("switch", { name, exact: true }).click();
  await expect(page.getByRole("status").filter({ hasText: "已开启该方向通信权限" })).toBeVisible();
  await expect(matrix.getByRole("switch", { name, exact: true })).toHaveAttribute("aria-checked", "true");
  await expect(matrixTab.locator(".seg-n")).toHaveText("0");
});
