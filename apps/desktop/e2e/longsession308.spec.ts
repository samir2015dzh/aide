import { expect, test, type Page } from "@playwright/test";
import { fromBinary } from "@bufbuild/protobuf";
import { ListSessionEventsRequestSchema, StreamSessionEventsRequestSchema } from "@aide/proto/local";
import { launch, sessionList, snap } from "./app";

// 工单 #308: a conversation of over a thousand events opens on its last segment, the earlier ones come in as it is
// scrolled up, what is being read staying where it is; a stream that breaks while the agent writes goes on after the
// last event it gave, with nothing missing, doubled or out of order.

const call = (page: Page, method: string, body: object) =>
  page.evaluate(
    async ([method, body]) => {
      const res = await fetch(`app://aide/api/aide.local.v1.LocalService/${method}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      return res.json();
    },
    [method, body] as const,
  );

type Win = Window & { asked: { method: string; body: number[] }[]; streams: AbortController[]; refuse: boolean };

/** Notes how the page reads events from here on (asked), and lets the test break its streams and refuse its pages. */
const watchReads = (page: Page) =>
  page.evaluate(() => {
    const w = window as unknown as Win;
    Object.assign(w, { asked: [], streams: [], refuse: false });
    const real = window.fetch.bind(window);
    window.fetch = async (input, init) => {
      const method = String(input instanceof Request ? input.url : input).split("/").at(-1)!;
      if (method !== "ListSessionEvents" && method !== "StreamSessionEvents") return real(input, init);
      if (w.refuse && method === "ListSessionEvents") throw new TypeError("Failed to fetch");
      const body = new Uint8Array(await new Response(init?.body).arrayBuffer());
      w.asked.push({ method, body: [...body] });
      const cut = new AbortController();
      if (method === "StreamSessionEvents") w.streams.push(cut);
      init?.signal?.addEventListener("abort", () => cut.abort());
      return real(input, { ...init, body, signal: cut.signal });
    };
  });

const asked = async (page: Page) =>
  (await page.evaluate(() => (window as unknown as Win).asked)).map(({ method, body }) =>
    method === "ListSessionEvents"
      ? { method, before: Number(fromBinary(ListSessionEventsRequestSchema, Uint8Array.from(body)).beforeSeq), after: 0 }
      : { method, before: 0, after: Number(fromBinary(StreamSessionEventsRequestSchema, Uint8Array.from(body).slice(5)).afterSeq) }, // its envelope first
  );

test("a long conversation opens on its last part, reads back as it is scrolled, and goes on after a broken stream", async () => {
  test.setTimeout(240_000);
  const { app, page } = await launch();
  await page.setViewportSize({ width: 1360, height: 900 });
  const title = `long-${process.pid}`;
  const turns = 8;
  const steps = 60;
  const turn = (n: number) => Array.from({ length: steps }, (_, i) => `say turn ${n} step ${i} of a long conversation\nshell go test ./part${i}`).join("\n");
  const st = await call(page, "GetStatus", {});
  const started = await call(page, "StartSession", {
    machineId: st.localMachineId,
    session: { idempotencyKey: title, agent: "claude", projectId: "demo", title, prompt: turn(0) },
  });
  const id: string = started.session?.sessionId;
  expect(id, JSON.stringify(started)).toBeTruthy();
  const now = async () => (await call(page, "ListSessions", {})).sessions.find((s: { sessionId: string }) => s.sessionId === id);
  const done = (n: number) => expect.poll(async () => { const s = await now(); return s?.status === "SESSION_STATUS_IDLE" ? s.progress.turnCount : 0; }, { timeout: 60_000 }).toBe(n);
  for (let n = 1; n < turns; n++) {
    await done(n);
    await call(page, "SendMessage", { sessionId: id, text: turn(n) });
  }
  await done(turns);
  const last = Number((await now()).progress.lastEventSeq);
  expect(last).toBeGreaterThan(1000);

  // The first screen: the last segment, then what comes after it. Never the whole conversation.
  await watchReads(page);
  await (await sessionList(page)).getByText(title, { exact: true }).click({ timeout: 30_000 });
  const log = page.getByRole("log", { name: "对话" });
  await expect(log).toContainText(`turn ${turns - 1} step ${steps - 1} of`, { timeout: 30_000 });
  await expect.poll(async () => (await asked(page)).filter((a) => a.method === "StreamSessionEvents").map((a) => a.after)).toEqual([last]);
  const first = await asked(page);
  expect(first[0]).toEqual({ method: "ListSessionEvents", before: 0, after: 0 });
  // The last turn is longer than a segment: read back to its start only.
  expect(first.length).toBeLessThanOrEqual(4);
  const rows = () => log.getAttribute("data-rows").then(Number);
  const shown = await rows();
  expect(shown).toBeLessThan(turns * steps);

  // Up a little by hand, then near the top: earlier rows come in, and the row being read stays where it was.
  const scroll = page.locator(".cscroll");
  await scroll.hover();
  await page.mouse.wheel(0, -900);
  await expect(page.locator(".tobottom.on")).toBeVisible();
  // One reading at a time could still be on: held off until the test looks.
  await page.evaluate(() => ((window as unknown as Win).refuse = true));
  await scroll.evaluate((el) => (el.scrollTop = 0.6 * el.clientHeight));
  const earlier = page.getByTestId("earlier");
  await expect(earlier).toHaveAttribute("data-state", "failed", { timeout: 30_000 });
  await scroll.evaluate((el) => (el.scrollTop = 0));
  await expect(earlier).toContainText("没读到更早的对话");
  await snap(page, "308-earlier-failed");
  await page.evaluate(() => ((window as unknown as Win).refuse = false));
  const moved = await scroll.evaluate(async (el) => {
    const top = () => el.getBoundingClientRect().top;
    const list = el.querySelector<HTMLElement>("[data-rows]")!;
    const at = [...el.querySelectorAll<HTMLElement>("[data-step-key]")].find((r) => r.getBoundingClientRect().bottom > top())!;
    const key = at.dataset.stepKey!;
    const where = () => el.querySelector<HTMLElement>(`[data-step-key="${key}"]`)!.getBoundingClientRect().top - top();
    const was = where();
    const had = list.dataset.rows;
    [...el.querySelectorAll<HTMLButtonElement>("[data-testid=earlier] button")].at(0)!.click();
    let most = 0;
    let after = 0;
    for (let i = 0; i < 300 && after < 30; i++) {
      await new Promise(requestAnimationFrame);
      if (list.dataset.rows !== had) after++;
      most = Math.max(most, Math.abs(where() - was));
    }
    return { most, after };
  });
  expect(moved.after).toBe(30);
  // The failed line at the top is as high as the one that loads; only the list grew, above.
  expect(moved.most).toBeLessThanOrEqual(2);

  // On up to the start: every row once, in order, and no earlier ones left to read.
  await expect
    .poll(
      async () => {
        await scroll.evaluate((el) => (el.scrollTop = 0));
        return earlier.count();
      },
      { timeout: 60_000, intervals: [200] },
    )
    .toBe(0);
  await scroll.evaluate((el) => (el.scrollTop = 0));
  await expect(log).toContainText("turn 0 step 0 of");
  await snap(page, "308-start");
  // Each turn: its prompt, and each step's words and work; the last work row also ends the turn. The first turn says its time.
  expect(await rows()).toBe(turns * (1 + 2 * steps) + 1);
  const pages = (await asked(page)).filter((a) => a.method === "ListSessionEvents").map((a) => a.before);
  expect(new Set(pages).size).toBe(pages.length); // no part read twice

  // The stream broken three times while the agent writes: it goes on after the last event it gave.
  await page.locator(".tobottom.on").click();
  await page.evaluate(() => ((window as unknown as Win).asked = []));
  await call(page, "SendMessage", { sessionId: id, text: Array.from({ length: 40 }, (_, i) => `say again ${i} here\nsleep 150ms`).join("\n") });
  for (const at of [4, 12, 20]) {
    await expect(log.locator(".am").filter({ hasText: `again ${at} here` })).toBeVisible({ timeout: 30_000 }); // not the prompt, which names them all
    await page.evaluate(() => (window as unknown as Win).streams.at(-1)!.abort());
  }
  await expect(log.locator(".am").filter({ hasText: "again 39 here" })).toBeVisible({ timeout: 60_000 });
  await done(turns + 1);
  const resumed = (await asked(page)).filter((a) => a.method === "StreamSessionEvents").map((a) => a.after);
  expect(resumed.length).toBeGreaterThanOrEqual(3);
  expect(Math.min(...resumed)).toBeGreaterThan(last);
  const said = (await log.locator(".am").allTextContents()).flatMap((x) => [...x.matchAll(/again (\d+) here/g)].map((m) => Number(m[1])));
  expect(said).toEqual(Array.from({ length: said.length }, (_, i) => 40 - said.length + i));
  expect(await rows()).toBe(turns * (1 + 2 * steps) + 1 + 1 + 40);
  await snap(page, "308-after-breaks");
  await app.close();
});
