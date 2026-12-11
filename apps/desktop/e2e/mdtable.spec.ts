import { expect, test, type Page } from "@playwright/test";
import { cli, launch, openFromSearch, snap } from "./app";

// A reply's table (工单 #271): its columns share the conversation's width, so the last column is never cut off and
// long text wraps in its column; a link to a file on the machine shows its words, not "[words](D:\…)"; a table whose
// columns cannot fit even at their narrowest scrolls sideways and says so under it.

const owners = [
  "有出处，而且不止一处，学习资料里现成的：",
  "",
  "| 出处 | 原文 |",
  "| --- | --- |",
  "| [安全工作专题学习资料.pdf](D:\\党务\\2026年度\\资料\\安全工作专题学习资料.pdf) 第 9—10 页 | “要坚持全国一盘棋、上下一条心、拧成一股绳，通过抓好一地一域的安全为国家整体安全创造条件，通过及时有效解决一个个具体问题为国家长治久安筑牢根基。” |",
  "| [学习材料汇编（第一期）](D:\\党务\\2026年度\\资料\\2026年度党支部学习材料汇编（第一期）.pdf) 第 23 页 | “各地区各部门要坚持全国一盘棋，自觉在大局下行动，下好全国一盘棋。要善于‘弹钢琴’，不能忘记整体……防止本位主义、地方保护主义。” |",
  "| [学习材料汇编（第三期）](D:\\党务\\2026年度\\资料\\2026年度党支部学习材料汇编（第三期）.pdf)（未来产业部分） | “引导各地牢固树立和践行正确政绩观，坚持全国一盘棋，因地制宜、错位发展。” |",
  "| [形势任务教育宣传提纲](D:\\党务\\2026年度\\资料\\长动集团2026年形式任务教育宣传提纲.pdf) | “形成全院‘一盘棋’的强大合力。” |",
];
const wide = [
  "| " + Array.from({ length: 12 }, (_, i) => `第${i + 1}列`).join(" | ") + " |",
  "|" + " --- |".repeat(12),
  "| " + Array.from({ length: 12 }, (_, i) => `第${i + 1}格的内容比较长`).join(" | ") + " |",
];

/** A finished session whose reply is lines, opened from the search. */
async function reply(page: Page, title: string, lines: string[]) {
  await cli("session", "start", "--project", "demo", "--agent", "gemini", "--title", title, "--prompt", "say " + lines.join("\\n"), "--wait");
  await openFromSearch(page, title);
  await expect(page.locator(".md table").first()).toBeVisible();
}

/** How far the table's content reaches past its box, in pixels. */
const spill = (page: Page) => page.locator(".md-table-scroll").first().evaluate((el) => el.scrollWidth - el.clientWidth);

test("a reply's table fits the conversation: no column cut off, file links show their words", async () => {
  const { app, page } = await launch();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await reply(page, "表格适配", owners);
    expect(await spill(page), "the last column is cut off").toBeLessThanOrEqual(1);
    const md = page.locator(".md").filter({ has: page.locator("table") }).first();
    await expect(md).toContainText("安全工作专题学习资料.pdf 第 9—10 页");
    await expect(md).not.toContainText("D:\\");
    await expect(page.locator(".md-table-more")).toHaveCount(0);
    await snap(page, "271-desktop");

    // A narrow window: the columns wrap more, still none cut off.
    await page.setViewportSize({ width: 760, height: 900 });
    await expect.poll(() => spill(page)).toBeLessThanOrEqual(1);
    await snap(page, "271-desktop-narrow");

    // Twelve columns cannot fit at their floor: the table scrolls and says so.
    await page.setViewportSize({ width: 1440, height: 900 });
    await reply(page, "表格很宽", wide);
    expect(await spill(page)).toBeGreaterThan(1);
    await expect(page.locator(".md-table-more")).toHaveText("表格较宽，左右滚动查看全部列");
    await snap(page, "271-desktop-wide");
  } finally {
    await app.close();
  }
});
