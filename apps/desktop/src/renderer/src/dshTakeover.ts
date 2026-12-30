// Taking over a DSH session from Aide (docs/dsh-takeover.md): the parts
// of the page that decide, without React.

import { Code, ConnectError } from "@connectrpc/connect";
import type { DSHBridge } from "@aide/proto/machine";

// DSHBridgeState's values (proto/aide/machine/v1/machine.proto), by number: the enum isn't
// imported, so that node --test loads this file as the other page logic.
const NOT_INSTALLED = 1;
const NOT_RUNNING = 2;
const RUNNING = 3;
const INCOMPATIBLE = 4;
// DSHBridgeOffline's: why an installed plugin does not answer, as its machine works it out (工单 #307).
const OFFLINE = [undefined, "closed", "restart", "starting", "silent", "noAnswer"] as const;

/** A message's id for DSH ("aide-" + 26 lowercase letters and digits), which drops a second one with it. */
export function newRequestId(random: (n: number) => Uint8Array = (n) => crypto.getRandomValues(new Uint8Array(n))): string {
  const alphabet = "0123456789abcdefghijklmnopqrstuvwxyz";
  return "aide-" + Array.from(random(26), (b) => alphabet[b % alphabet.length]).join("");
}

/**
 * After a send failed: keep the same id when DSH may yet have taken it
 * (it ran out of time), so sending again can't make two; a refusal sent
 * nothing, so the next try is a new message.
 */
export function retryKeepsId(e: unknown): boolean {
  return e instanceof ConnectError && e.code === Code.DeadlineExceeded;
}

/** outdated: it runs, but out of date (工单 #283, the machine's DSHBridge.outdated): said, with the way to the new one. */
export type BridgeView = { ok: boolean; key: "running" | "notInstalled" | "notRunning" | "closed" | "restart" | "starting" | "silent" | "noAnswer" | "incompatible" | "unknown"; detail: string; outdated?: boolean };

/** What the page says of the bridge plugin; ok: messages can go. */
export function bridgeView(b: Pick<DSHBridge, "state" | "version" | "detail"> & Partial<Pick<DSHBridge, "outdated" | "offline">> | undefined): BridgeView {
  switch (b?.state as number | undefined) {
    case RUNNING:
      return { ok: true, key: "running", detail: b!.version, outdated: !!b!.outdated };
    case NOT_INSTALLED:
      return { ok: false, key: "notInstalled", detail: b!.detail };
    case NOT_RUNNING:
      return { ok: false, key: OFFLINE[b!.offline ?? 0] ?? "notRunning", detail: b!.detail };
    case INCOMPATIBLE:
      return { ok: false, key: "incompatible", detail: b!.detail };
    default:
      return { ok: false, key: "unknown", detail: "" };
  }
}

/**
 * What must be updated before files can go with a message (工单 #315), "" where they can: the plugin, when that machine's
 * Aide brings one that takes them (0.8.0 on); else that Aide itself, which would drop them without a word.
 */
export function dshFilesNeed(b: Pick<DSHBridge, "latestVersion" | "attachments">): "" | "plugin" | "machine" {
  return b.attachments ? "" : brings(b.latestVersion, 8);
}

/** The same for steering a message into the turn that runs and for changing what waits: plugin 0.10.0 on. */
export function dshQueueNeed(b: Pick<DSHBridge, "latestVersion" | "queue">): "" | "plugin" | "machine" {
  return b.queue ? "" : brings(b.latestVersion, 10);
}

const brings = (latest: string, wants: number): "plugin" | "machine" => {
  const [major, minor] = latest.split(".").map(Number);
  return major > 0 || minor >= wants ? "plugin" : "machine";
};

// What the session has not taken yet: DSH's queue of it, and before DSH shows it anywhere, the message just sent.

/** A message just sent from here: after, the last event shown then; inQueue: DSH's queue has had it. */
export type JustSent = { requestId: string; text: string; files: number; steered: boolean; after: bigint; inQueue: boolean };

type Written = { seq: bigint; kind: { case?: string; value?: unknown } };
type UserWords = { text: string; from: string; clientMessageIds: string[] };

/** Whether the transcript has the message: by its id, or from a machine that does not give one, by its words since. */
const written = (events: readonly Written[], requestId: string, just?: JustSent): boolean =>
  events.some((e) => {
    if (e.kind.case !== "userMessage") return false;
    const m = e.kind.value as UserWords;
    if (m.clientMessageIds.length > 0) return m.clientMessageIds.includes(requestId);
    return just !== undefined && e.seq > just.after && m.from === "owner" && m.text.trim() === just.text.trim();
  });

/** The queue without what the transcript already has: DSH writes a message as it takes it up. */
export function dshWaiting<T extends { requestId: string }>(events: readonly Written[], queue: readonly T[]): T[] {
  return queue.filter((q) => q.requestId === "" || !written(events, q.requestId));
}

/** The message just sent, while nothing else shows it: not the transcript, and not the queue, which it left if it was there. */
export function dshJustSent(events: readonly Written[], queue: readonly { requestId: string }[], just: JustSent | undefined): JustSent | undefined {
  if (!just || written(events, just.requestId, just)) return undefined;
  const queued = queue.some((q) => q.requestId === just.requestId);
  return queued ? { ...just, inQueue: true } : just.inQueue ? undefined : just;
}

// DSH's models in the takeover composer (工单 #226): one choice a model, named provider first (工单 #117: the machine
// names a router's model without its route); its efforts go to an effort control of their own, never a choice each.
// A model's value is its provider and model, apart by a NUL: a model's ID can hold "/" (a router's).

type DSHModelOption = { provider: string; providerName: string; model: string; modelName: string; efforts: string[] };
type DSHModel = { provider: string; model: string; effort: string };

export type DSHModelChoice = { value: string; label: string; provider: string; model: string; efforts: string[] };

export const dshModelValue = (provider: string, model: string): string => (provider || model ? `${provider}\u0000${model}` : "");

export function dshModelChoices(models: DSHModelOption[]): DSHModelChoice[] {
  return models.map((m) => ({
    value: dshModelValue(m.provider, m.model),
    label: [...new Set([m.providerName || m.provider, m.modelName || m.model].filter(Boolean))].join(" · "),
    provider: m.provider,
    model: m.model,
    efforts: m.efforts,
  }));
}

/** The effort once another model is picked, as for every agent: kept where that model takes it, else its default (""). */
export function dshEffortFor(choice: DSHModelChoice | undefined, effort: string): string {
  return choice && choice.efforts.includes(effort) ? effort : "";
}

/**
 * What a message asks DSH to go on with: the model picked ("" the one it runs) with the effort, combined as DSH sets
 * them; undefined when that is what the session runs.
 */
export function dshPickedModel(choices: DSHModelChoice[], current: DSHModel | undefined, value: string, effort: string): DSHModel | undefined {
  const c = choices.find((x) => x.value === (value || dshModelValue(current?.provider ?? "", current?.model ?? "")));
  const want = { provider: c?.provider ?? current?.provider ?? "", model: c?.model ?? current?.model ?? "", effort };
  if (!want.provider && !want.model) return undefined;
  if (current && want.provider === current.provider && want.model === current.model && want.effort === (current.effort ?? "")) return undefined;
  return want;
}
