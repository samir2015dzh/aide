import { expect, test, type Page } from "@playwright/test";
import { launch, sessionList, snap } from "./app";

// Several questions waiting: one answered on its session's page, the next comes by itself; or each is answered from
// its notification, where the system's take an answer.

const call = (page: Page, method: string, body: object) =>
  page.evaluate(
    async ([method, body]) => {
      const res = await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      return res.json();
    },
    [method, body] as const,
  );

const session = async (page: Page, id: string) => (await call(page, "ListSessions", {})).sessions.find((s: { sessionId: string }) => s.sessionId === id);
const status = async (page: Page, id: string): Promise<string> => (await session(page, id))?.status;

/** A session the owner started, waiting for the answer to its question. */
async function asks(page: Page, title: string, question: string): Promise<string> {
  const st = await call(page, "GetStatus", {});
  const started = await call(page, "StartSession", { machineId: st.localMachineId, session: { idempotencyKey: title, agent: "claude", projectId: "demo", title, prompt: `ask 颜色|${question}|红,蓝` } });
  const id: string = started.session?.sessionId;
  expect(id, JSON.stringify(started)).toBeTruthy();
  await expect.poll(() => status(page, id), { timeout: 30_000 }).toBe("SESSION_STATUS_WAITING_INPUT");
  return id;
}

const open = async (page: Page, title: string) => (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });

test("a question answered, the next session that asks comes by itself, unless something is being written", async () => {
  test.setTimeout(120_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const titles = ["a", "b", "c"].map((x) => `ask-${x}-${process.pid}`);
  const ids: Record<string, string> = {};
  for (const t of titles) ids[t] = await asks(page, t, `${t} 选哪个颜色`);
  const ctl = page.getByRole("group", { name: "问题" });
  const log = page.getByRole("log", { name: "对话" });
  const box = page.locator(".mbox textarea");

  const a = titles[0];
  await open(page, a);
  await expect(ctl).toContainText(`${a} 选哪个颜色`);
  await page.keyboard.press("1");
  // Typing on as the page changes: 1 and Return at once on the next question choose nothing there.
  const typedOn = page.evaluate(async (was) => {
    for (let i = 0; i < 3000; i++) {
      await new Promise(requestAnimationFrame);
      const panel = [...document.querySelectorAll(".qx")].find((x) => !x.textContent!.includes(was));
      if (!panel) continue;
      for (const key of ["1", "Enter"]) document.body.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
      await new Promise((r) => setTimeout(r, 200));
      return [...panel.querySelectorAll("[role=radio]")].map((x) => x.getAttribute("aria-checked"));
    }
    return [];
  }, `${a} 选哪个颜色`);
  await page.keyboard.press("Enter");
  const toast = page.locator(".toast");
  await expect(toast).toContainText("已回答，这是下一个");
  // Over the question, not on it: its options and its field are free.
  await expect.poll(async () => {
    const at = (await toast.boundingBox())!;
    return at.y + at.height <= (await ctl.boundingBox())!.y;
  }).toBe(true);
  expect(await typedOn).toEqual(["false", "false"]);
  const asked = await ctl.textContent();
  const [c, b] = titles.slice(1).sort((x) => (asked!.includes(x) ? -1 : 1)); // the next, and the last
  await snap(page, "answer-next");
  await expect.poll(() => status(page, ids[a])).toBe("SESSION_STATUS_IDLE");
  expect(await status(page, ids[c])).toBe("SESSION_STATUS_WAITING_INPUT");

  // And back to the one just answered.
  await toast.getByRole("button", { name: "回上一个" }).click();
  await expect(log).toContainText("answer: 红");
  await expect(ctl).toHaveCount(0);

  // Something half written there stays in sight: no going on.
  await open(page, c);
  await box.fill("还没写完");
  await ctl.getByRole("radio", { name: /蓝/ }).click();
  await ctl.getByRole("button", { name: /^回答/ }).click();
  await expect(toast).toContainText("继续工作");
  await expect(log).toContainText("answer: 蓝");
  await box.fill("");

  // Left to the agent, the last one: nothing else asks, so it stays.
  await open(page, b);
  await ctl.getByRole("button", { name: "不回答", exact: true }).click();
  await expect(toast).toContainText("已告诉它自行判断");
  await expect(log).toContainText("declined");
  await app.close();
});

type Hook = {
  notifications(): { id: string; title: string; body: string; answers?: { options: string[]; reply: boolean }; answer?: (a: { option: string } | { text: string }) => void }[];
};

test("a question is answered from its notification, the same one still waiting; what could not be sent says so", async () => {
  test.setTimeout(120_000);
  const { app, page } = await launch(undefined, { env: { AIDE_TEST_NOTICE_ANSWERS: "1" } });
  const posted = () => app.evaluate(() => (globalThis as unknown as { aideTest: Hook }).aideTest.notifications().map(({ id, answers }) => ({ id, options: answers?.options, reply: answers?.reply })));
  const notice = (id: string) => ({ id: `session-question-${id}`, options: ["红", "蓝"], reply: true });
  const give = (id: string, a: { option: string } | { text: string }) =>
    app.evaluate((_, [id, a]) => (globalThis as unknown as { aideTest: Hook }).aideTest.notifications().find((n) => n.id === `session-question-${id}`)!.answer!(a), [id, a] as const);
  const log = page.getByRole("log", { name: "对话" });
  const [one, two, three] = ["one", "two", "three"].map((x) => `notice-${x}-${process.pid}`);

  const first = await asks(page, one, "选哪个颜色");
  await expect.poll(posted).toContainEqual(notice(first));
  await give(first, { option: "蓝" });
  await expect.poll(() => status(page, first)).toBe("SESSION_STATUS_IDLE");
  await expect.poll(async () => (await posted()).map((n) => n.id)).not.toContain(notice(first).id);

  // An answer that is not taken (no such option) says so, and its notification opens the page; then in one's own words.
  const second = await asks(page, two, "选哪个颜色");
  await expect.poll(posted).toContainEqual(notice(second));
  await give(second, { option: "紫" });
  await expect.poll(() => app.evaluate(() => (globalThis as unknown as { aideTest: Hook }).aideTest.notifications().map(({ id, title, body }) => ({ id, title, body }))))
    .toContainEqual({ id: `answer-${second}`, title: "回答没发出去", body: `「${two}」还在等你。点这里打开，再答一次。` });
  await give(second, { text: " 绿 " });
  await expect.poll(() => status(page, second)).toBe("SESSION_STATUS_IDLE");
  await open(page, two);
  await expect(log).toContainText("answer: 绿");

  // Answered meanwhile somewhere else: its page opens, and nothing is sent.
  const third = await asks(page, three, "选哪个颜色");
  await expect.poll(posted).toContainEqual(notice(third));
  await app.evaluate((_, id) => {
    const g = globalThis as unknown as { aideTest: Hook; kept: unknown };
    g.kept = g.aideTest.notifications().find((n) => n.id === `session-question-${id}`)!.answer;
  }, third);
  const asked = (await session(page, third)).progress.pendingQuestion;
  await call(page, "AnswerQuestion", { sessionId: third, questionId: asked.questionId, answers: [{ itemId: asked.items[0].id, selected: ["红"] }] });
  await expect.poll(async () => (await posted()).map((n) => n.id)).not.toContain(notice(third).id);
  await app.evaluate(() => (globalThis as unknown as { kept: (a: { option: string }) => void }).kept({ option: "蓝" }));
  await expect(log).toContainText("answer: 红");
  await app.close();
});
