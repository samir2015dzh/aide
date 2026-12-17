import { expect, test, type Page } from "@playwright/test";
import { launch, openFromSearch, snap } from "./app";

// 工单 #295 条目 2: a web page a turn hands over can be seen rendered, beside its tag (which still opens the changes):
// read from the machine, drawn in a frame sandboxed with no permission at all, its scripts not run.
// 工单 #296 条目 2: a session's draft follows the owner across devices through its machine: one written elsewhere comes
// into the box; the words written here reach the machine once the typing stops; once sent, the machine's copy is empty.

const call = (page: Page, method: string, body: object) =>
  page.evaluate(
    async ([method, body]) =>
      (await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) })).json(),
    [method, body] as const,
  );

// Started from the app itself (as the owner does), so its composer is there; opened from the search once it finished.
async function startOwn(page: Page, title: string, prompt: string): Promise<string> {
  await page.setViewportSize({ width: 1440, height: 800 });
  const st = await call(page, "GetStatus", {});
  const r = await call(page, "StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "claude", projectId: "demo", title, prompt } });
  await openFromSearch(page, title);
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  return r.session.sessionId;
}

test("a page handed over opens rendered in a sandboxed frame; its tag still opens the changes", async () => {
  const page$ = "<!doctype html><title>周报</title><h1>本周周报</h1><p id=\"p\">三件事都做完了。</p><script>document.getElementById('p').textContent = 'script ran'</script>";
  const prompt = `write out/report.html ${page$}\nsay 好了：[周报](out/report.html)，另见 [方案](docs/plan.md)。`;
  const { app, page } = await launch();
  try {
    await startOwn(page, "网页预览", prompt);
    const reply = page.getByRole("log", { name: "对话" }).locator(".am.end");
    await expect(reply).toContainText("好了");
    const tags = reply.getByRole("list", { name: "这一轮交付的文件和链接" });
    // The tag as it was (工单 #248); a preview beside the page's, none beside a document's.
    await expect(tags.getByRole("button", { name: "report.html", exact: true })).toHaveAttribute("title", "在改动里打开 out/report.html");
    await expect(tags.getByRole("button", { name: "预览 plan.md" })).toHaveCount(0);
    await tags.getByRole("button", { name: "预览 report.html" }).click();

    const dialog = page.getByRole("dialog", { name: "预览：report.html" });
    await expect(dialog).toContainText("只读预览：页面里的脚本不运行，也不读取网络上的内容");
    const frame = dialog.locator("iframe");
    // Sandboxed with nothing allowed: no scripts, no same origin, no forms, popups or top navigation.
    await expect(frame).toHaveAttribute("sandbox", "");
    expect(await frame.getAttribute("srcdoc")).toContain(`<meta http-equiv="Content-Security-Policy" content="default-src 'none';`);
    const inside = page.frameLocator(".pg-frame");
    await expect(inside.getByRole("heading", { name: "本周周报" })).toBeVisible();
    await expect(inside.locator("#p")).toHaveText("三件事都做完了。");
    // Another origin than the app's (no allow-same-origin): neither reaches into the other.
    const reach = await page.evaluate(() => {
      try {
        return (document.querySelector(".pg-frame") as HTMLIFrameElement).contentWindow?.document ? "reached" : "none";
      } catch {
        return "blocked";
      }
    });
    expect(reach).toBe("blocked");
    await snap(page, "295-page-preview");
    await dialog.getByRole("button", { name: "关闭" }).click();
    await expect(dialog).toBeHidden();

    // The tag still opens the changes at the file.
    await tags.getByRole("button", { name: "report.html", exact: true }).click();
    await expect(page.getByRole("region", { name: "改动" }).getByRole("group", { name: "out/report.html" })).toHaveClass(/focused/);
  } finally {
    await app.close();
  }
});

test("a draft written on another device comes into the box; the words written here reach the machine, and leave once sent", async () => {
  const { app, page } = await launch();
  try {
    const id = await startOwn(page, "草稿跟随", "say 好了");
    await expect(page.getByRole("log", { name: "对话" })).toContainText("好了");
    const box = page.locator(".mbox").getByRole("textbox", { name: /^发给 .+ 的消息$/ });
    await expect(box).toHaveValue("");
    const kept = async () => ((await call(page, "ListSessions", {})).sessions as { sessionId: string; draft?: { text?: string } }[]).find((s) => s.sessionId === id)?.draft;

    // Written on the phone (the machine is told as the phone's core tells it): here, with no reload.
    await call(page, "SetSessionDraft", { sessionId: id, text: "手机上写到一半" });
    await expect(box).toHaveValue("手机上写到一半");
    await snap(page, "296-draft-followed");

    // Written on here: the machine has it once the typing stopped.
    await box.click();
    await box.press("End");
    await box.pressSequentially("，桌面接着写");
    await expect.poll(async () => (await kept())?.text).toBe("手机上写到一半，桌面接着写");

    // Sent: the machine's copy is empty, so the phone's box empties too.
    await box.press("Enter");
    await expect(page.getByRole("log", { name: "对话" }).locator(".um").filter({ hasText: "手机上写到一半，桌面接着写" })).toBeVisible();
    await expect(box).toHaveValue("");
    await expect.poll(async () => (await kept())?.text ?? "").toBe("");
    expect(await kept()).toBeDefined();
  } finally {
    await app.close();
  }
});
