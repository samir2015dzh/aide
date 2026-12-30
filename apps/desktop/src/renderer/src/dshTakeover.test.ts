import assert from "node:assert/strict";
import { test } from "node:test";
import { Code, ConnectError } from "@connectrpc/connect";
import type { DSHBridge } from "@aide/proto/machine";
import { bridgeView, dshEffortFor, dshFilesNeed, dshJustSent, dshModelChoices, dshPickedModel, dshQueueNeed, dshWaiting, newRequestId, retryKeepsId, type JustSent } from "./dshTakeover.ts";

test("a message's id is aide- and 26 lowercase letters and digits, as the machine takes it", () => {
  const id = newRequestId();
  assert.match(id, /^aide-[0-9a-z]{26}$/);
  assert.notEqual(newRequestId(), id);
  assert.equal(newRequestId((n) => new Uint8Array(n).fill(35)), "aide-" + "z".repeat(26));
});

test("only a timeout keeps the id for the retry", () => {
  assert.equal(retryKeepsId(new ConnectError("slow", Code.DeadlineExceeded)), true);
  assert.equal(retryKeepsId(new ConnectError("off", Code.FailedPrecondition)), false);
  assert.equal(retryKeepsId(new Error("x")), false);
});

test("the bridge as the page tells it", () => {
  // DSHBridgeState: 1 not installed, 2 not running, 3 running, 4 incompatible.
  const b = (state: number, version = "", detail = "") => ({ state, version, detail }) as Pick<DSHBridge, "state" | "version" | "detail">;
  assert.deepEqual(bridgeView(b(3, "0.1.0")), { ok: true, key: "running", detail: "0.1.0", outdated: false });
  // Running but out of date, as its machine says (工单 #283): still sends, and says so with the way to the new one.
  assert.deepEqual(bridgeView({ ...b(3, "0.3.0"), outdated: true }), { ok: true, key: "running", detail: "0.3.0", outdated: true });
  assert.deepEqual(bridgeView(b(1, "", "install it")), { ok: false, key: "notInstalled", detail: "install it" });
  assert.equal(bridgeView(b(2)).key, "notRunning");
  // Why an installed one does not answer, as its machine says (工单 #307).
  assert.deepEqual([1, 2, 3, 4, 5].map((offline) => bridgeView({ ...b(2), offline }).key), ["closed", "restart", "starting", "silent", "noAnswer"]);
  assert.equal(bridgeView(b(4)).key, "incompatible");
  assert.deepEqual(bridgeView(undefined), { ok: false, key: "unknown", detail: "" });
});

test("工单 #315: what must be updated before files can go: the plugin where that Aide brings one that takes them, else that Aide", () => {
  assert.equal(dshFilesNeed({ latestVersion: "0.8.0", attachments: true }), "");
  assert.equal(dshFilesNeed({ latestVersion: "0.8.0", attachments: false }), "plugin");
  assert.equal(dshFilesNeed({ latestVersion: "1.0.0", attachments: false }), "plugin");
  assert.equal(dshFilesNeed({ latestVersion: "0.7.0", attachments: false }), "machine");
  assert.equal(dshFilesNeed({ latestVersion: "", attachments: false }), "machine");
});

test("what must be updated before a message can be steered in, and what waits changed: the plugin from 0.10.0 on", () => {
  assert.equal(dshQueueNeed({ latestVersion: "0.10.0", queue: true }), "");
  assert.equal(dshQueueNeed({ latestVersion: "0.10.0", queue: false }), "plugin");
  assert.equal(dshQueueNeed({ latestVersion: "1.0.0", queue: false }), "plugin");
  assert.equal(dshQueueNeed({ latestVersion: "0.9.1", queue: false }), "machine");
});

test("a message just sent shows until the transcript or DSH's queue has it, each message once", () => {
  const user = (seq: bigint, text: string, ids: string[] = [], from = "owner") => ({ seq, kind: { case: "userMessage", value: { text, from, clientMessageIds: ids } } });
  const just: JustSent = { requestId: "aide-1", text: "go on", files: 0, steered: false, after: 5n, inQueue: false };
  // Neither has it yet: shown, also beside an older message with the same words.
  assert.equal(dshJustSent([user(3n, "go on")], [], just), just);
  // Queued: DSH's queue shows it; once it left the queue it is not shown again, written yet or not (it may have been taken back).
  const queued = dshJustSent([], [{ requestId: "aide-1" }], just);
  assert.deepEqual(queued, { ...just, inQueue: true });
  assert.equal(dshJustSent([], [], queued), undefined);
  // Written: by its id, or from a machine that gives none, by the owner's same words since.
  assert.equal(dshJustSent([user(6n, "go on", ["aide-1"])], [], just), undefined);
  assert.equal(dshJustSent([user(6n, "go on\n")], [], just), undefined);
  assert.equal(dshJustSent([user(6n, "go on", ["aide-2"])], [], just), just);
  assert.equal(dshJustSent([user(6n, "go on", [], "")], [], just), just);
  // What the transcript has is not shown as waiting too; one typed in DSH has no id to know it by.
  assert.deepEqual(dshWaiting([user(6n, "go on", ["aide-1"])], [{ requestId: "aide-1" }, { requestId: "aide-2" }, { requestId: "" }]), [{ requestId: "aide-2" }, { requestId: "" }]);
});

test("工单 #226: one choice a model, provider first; its efforts apart; sent combined, nothing when unchanged", () => {
  const choices = dshModelChoices([
    { provider: "deepseek-account", providerName: "DeepSeek Account", model: "deepseek-v4.1-flash", modelName: "DeepSeek-V4.1-Flash", efforts: ["off", "low", "high", "max"] },
    { provider: "magpie", providerName: "magpie", model: "deepseek/deepseek-v4-pro", modelName: "deepseek-v4-pro", efforts: ["low", "high"] },
    { provider: "magpie", providerName: "magpie", model: "workbuddy-2/cn:deepseek-v4.1-flash", modelName: "deepseek-v4.1-flash", efforts: [] },
  ]);
  assert.deepEqual(
    choices.map((c) => c.label),
    ["DeepSeek Account · DeepSeek-V4.1-Flash", "magpie · deepseek-v4-pro", "magpie · deepseek-v4.1-flash"],
  );
  const current = { provider: "deepseek-account", model: "deepseek-v4.1-flash", effort: "high" };
  assert.equal(dshPickedModel(choices, current, "", "high"), undefined);
  assert.deepEqual(dshPickedModel(choices, current, "", "max"), { provider: "deepseek-account", model: "deepseek-v4.1-flash", effort: "max" });
  // A router's model, its ID holding "/" and ":", sent whole.
  assert.deepEqual(dshPickedModel(choices, current, choices[1].value, "low"), { provider: "magpie", model: "deepseek/deepseek-v4-pro", effort: "low" });
  assert.equal(dshEffortFor(choices[1], "high"), "high");
  assert.equal(dshEffortFor(choices[2], "high"), "");
  assert.equal(dshEffortFor(choices[1], "max"), "");
});
