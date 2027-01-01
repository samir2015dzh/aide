import {
  FailureKind,
  QuestionResolution,
  type AttachmentInfo,
  type CacheWarmupEvent,
  type ErrorEvent,
  type Failure,
  type ForwardedInfo,
  type MessageRoute,
  type Question,
  type QuestionResolved,
  type SessionEvent,
  type SessionRescued,
  type ToolCall,
  type ToolResult,
  type TurnCompleted,
  type WorkspaceRequest,
} from "@aide/proto/session";
import { t } from "./i18n";
import { dateOf } from "./sessions";

// A session's conversation as the window shows it, made from its events.

/** One row of the conversation. */
export type TranscriptItem =
  /**
   * asker: who asked for the turn (a client id; "" from before messages). woken: the session began it by itself, as
   * work its agent left running in the background ended (工单 #276), wokenBy what ended, as the agent said it.
   */
  | { kind: "turn"; seq: bigint; turn: number; at: Date | undefined; asker: string; woken?: boolean; wokenBy?: string }
  /** from: who wrote it ("owner", an agent's client id, or "" when not known); fromName: an agent's name. */
  /** attachments: the files that went with it (工单 #143), its text the words alone, without the list the agent reads. */
  | { kind: "user"; seq: bigint; text: string; at: Date | undefined; from: string; fromName: string; attachments?: AttachmentInfo[]; forwarded?: ForwardedInfo; route?: MessageRoute }
  | { kind: "agent"; seq: bigint; text: string; at: Date | undefined }
  /** A tool call with its result, once there is one; running: the agent is still in it. */
  /** unknown: its turn was cut short before it answered, so nobody can say whether it took effect (工单 #323). */
  /** resultSeq: its result's event, when it has one; decision/reason preserved even when "allow" for auto-allow trace badges (工单 #210). */
  | { kind: "tool"; seq: bigint; call: ToolCall; result: ToolResult | undefined; resultSeq?: bigint; running: boolean; unknown?: boolean; decision?: string; reason?: string }
  | { kind: "question"; seq: bigint; question: Question; resolution: QuestionResolved | undefined }
  /** took: how long the turn went, in ms; not known when its start is not among the events. */
  | { kind: "turnEnd"; seq: bigint; end: TurnCompleted; took?: number }
  | { kind: "error"; seq: bigint; error: ErrorEvent }
  /** The session was rolled back to the end of turn (0: its base): turns turn+1 to lastTurn, above, were discarded. */
  | { kind: "rollback"; seq: bigint; turn: number; lastTurn: number; by: string }
  /**
   * A message between the session and one of the owner's agents
   * (docs/agent-messages.md): in, written to the session (delivered: what
   * became of it; attachments: the files that came with it, 工单 #240), or out, written by its coding agent.
   */
  | { kind: "message"; seq: bigint; direction: "in" | "out"; name: string; address: string; text: string; delivered: string; attachments?: AttachmentInfo[] }
  /**
   * A managed workspace's request to its coordinator, or a change to one
   * (docs/workspace-requests.md): shown, never acted on, here.
   */
  | { kind: "workspaceRequest"; seq: bigint; request: WorkspaceRequest }
  /** Rescued session lineage summary (工单 #211). */
  | { kind: "rescued"; seq: bigint; rescued: SessionRescued; at: Date | undefined }
  /** Prompt cache keepalive warmup record (工单 #214). */
  | { kind: "cacheWarmup"; seq: bigint; warmup: CacheWarmupEvent; at: Date | undefined }
  /** Work left running in the background stopped with its agent's process, and won't wake the session (工单 #276). */
  | { kind: "backgroundStopped"; seq: bigint; tasks: string[]; reason: string }
  /** One of the owner's agents stopped or archived the session for the owner (工单 #284): who (client id, its name then) and when. */
  | { kind: "agentControl"; seq: bigint; action: "interrupt" | "archive"; by: string; byName: string; at: Date | undefined }
  /** Its agent compacted its context here, the conversation so far now a summary of it (工单 #292): a status event, reason "compacted". */
  | { kind: "compacted"; seq: bigint; at: Date | undefined }
  /** Where DSH runs the session from here on (所有者 2026-12-31): a DSH of Aide's own while DSH Desktop can't; there again. */
  | { kind: "dshRuns"; seq: bigint; inDesktop: boolean };

/** Extracts scoped read-only auto-allow trace info when decision === "allow" and reason carries auto-allow / session-allow (工单 #210). */
export function autoAllowTrace(call: { decision?: string; reason?: string; kind?: string }): { scope: "once" | "session"; category: string } | undefined {
  if (call.decision !== "allow" || !call.reason) return undefined;
  if (call.reason.startsWith("auto-allow:")) {
    return { scope: "once", category: call.reason.slice("auto-allow:".length).trim() || call.kind || "read" };
  }
  if (call.reason.startsWith("session-allow:")) {
    return { scope: "session", category: call.reason.slice("session-allow:".length).trim() || call.kind || "read" };
  }
  return undefined;
}

/**
 * transcript pairs tool calls with their results and questions with their
 * answers; status changes are left out (the header shows the status), but
 * for a compaction of the agent's context, said where it happened.
 * running: a turn is in progress, so its last unanswered tool call runs.
 */
export function transcript(events: SessionEvent[], running: boolean): TranscriptItem[] {
  const results = new Map<string, ToolResult>();
  const resultSeqs = new Map<string, bigint>();
  const resolutions = new Map<string, QuestionResolved>();
  let lastCall: bigint | undefined;
  for (const e of events) {
    if (e.kind.case === "toolResult") {
      results.set(e.kind.value.callId, e.kind.value);
      resultSeqs.set(e.kind.value.callId, e.seq);
    }
    if (e.kind.case === "questionResolved") resolutions.set(e.kind.value.questionId, e.kind.value);
    if (e.kind.case === "toolCall") lastCall = e.seq;
  }
  const items: TranscriptItem[] = [];
  let started: Date | undefined;
  for (const e of events) {
    const at = dateOf(e.ts);
    const seq = e.seq;
    switch (e.kind.case) {
      case "turnStarted": {
        const v = e.kind.value;
        started = at;
        items.push({ kind: "turn", seq, turn: v.turn, at, asker: v.asker, ...(v.woken ? { woken: true, wokenBy: v.wokenBy } : {}) });
        break;
      }
      case "userMessage":
        items.push({ kind: "user", seq, text: userWords(e.kind.value.text, e.kind.value.attachments.length), at, from: e.kind.value.from, fromName: e.kind.value.fromName, attachments: e.kind.value.attachments, forwarded: e.kind.value.forwarded, route: e.kind.value.route });
        break;
      case "agentMessage":
        items.push({ kind: "agent", seq, text: e.kind.value.text, at });
        break;
      case "toolCall": {
        const c = e.kind.value;
        const result = results.get(c.callId);
        items.push({
          kind: "tool",
          seq,
          call: c,
          result,
          resultSeq: resultSeqs.get(c.callId),
          running: !result && running && seq === lastCall && c.decision !== "deny",
          decision: c.decision,
          reason: c.reason,
        });
        break;
      }
      case "questionAsked": {
        const q = e.kind.value.question;
        if (q) items.push({ kind: "question", seq, question: q, resolution: resolutions.get(q.questionId) });
        break;
      }
      case "turnCompleted":
        if (e.kind.value.isError)
          for (let i = items.length - 1; i >= 0 && items[i].kind !== "turn"; i--) {
            const it = items[i];
            if (it.kind === "tool" && !it.result && it.decision !== "deny") it.unknown = true;
          }
        items.push({ kind: "turnEnd", seq, end: e.kind.value, took: at && started ? at.getTime() - started.getTime() : undefined });
        started = undefined;
        break;
      case "error":
        items.push({ kind: "error", seq, error: e.kind.value });
        break;
      case "rolledBack":
        items.push({ kind: "rollback", seq, turn: e.kind.value.turn, lastTurn: e.kind.value.lastTurn, by: e.kind.value.by });
        break;
      case "messageReceived": {
        const m = e.kind.value;
        items.push({ kind: "message", seq, direction: "in", name: m.fromName, address: m.from, text: m.text, delivered: m.delivered, attachments: m.attachments });
        break;
      }
      case "messageSent": {
        const m = e.kind.value;
        items.push({ kind: "message", seq, direction: "out", name: m.toName, address: m.to, text: m.text, delivered: "" });
        break;
      }
      case "workspaceRequest":
        items.push({ kind: "workspaceRequest", seq, request: e.kind.value });
        break;
      case "sessionRescued":
        items.push({ kind: "rescued", seq, rescued: e.kind.value, at });
        break;
      case "cacheWarmup":
        items.push({ kind: "cacheWarmup", seq, warmup: e.kind.value, at });
        break;
      case "backgroundStopped":
        items.push({ kind: "backgroundStopped", seq, tasks: e.kind.value.tasks, reason: e.kind.value.reason });
        break;
      case "agentControl": {
        const c = e.kind.value;
        if (c.action === "interrupt" || c.action === "archive") items.push({ kind: "agentControl", seq, action: c.action, by: c.by, byName: c.byName, at });
        break;
      }
      case "status":
        if (e.kind.value.reason === "compacted") items.push({ kind: "compacted", seq, at });
        else if (e.kind.value.reason === "dsh_by_itself" || e.kind.value.reason === "dsh_desktop") items.push({ kind: "dshRuns", seq, inDesktop: e.kind.value.reason === "dsh_desktop" });
        break;
    }
  }
  return items;
}

/**
 * The checkpoints a session can be rolled back to: each turn's first message (its prompt), by seq, with the turn
 * that rolling back there keeps (the one before it, 0 for the first). Turns a rollback discarded have none.
 */
export function checkpoints(items: readonly { kind: string; seq: bigint; turn?: number }[]): Map<bigint, number> {
  const out = new Map<bigint, number>();
  let turn = 0;
  let first = false;
  for (const it of items) {
    if (it.kind === "turn") {
      turn = it.turn ?? 0;
      first = true;
    } else if (it.kind === "user" && first) {
      out.set(it.seq, turn - 1);
      first = false;
    } else if (it.kind === "rollback") {
      for (const [seq, kept] of out) if (kept >= (it.turn ?? 0)) out.delete(seq);
    }
  }
  return out;
}

/** When the latest turn started, if the events tell. */
export function turnStartedAt(events: SessionEvent[]): Date | undefined {
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].kind.case === "turnStarted") return dateOf(events[i].ts);
  }
  return undefined;
}

/** The turn was stopped on purpose (by the owner or the agent), not by a failure. */
export function isInterruption(f: Failure | undefined): boolean {
  return f?.kind === FailureKind.INTERRUPTED;
}

/** Who stopped an interrupted turn, as the machine recorded it: "owner" or an agent's client id. */
export function interrupter(f: Failure | undefined): string | undefined {
  const prefix = "interrupted by ";
  return isInterruption(f) && f!.message.startsWith(prefix) ? f!.message.slice(prefix.length) : undefined;
}

/**
 * How a question was settled. name: who answered, by the id the machine
 * recorded (the owner is "You").
 */
export function resolutionTitle(r: QuestionResolved, name: (by: string) => string = (by) => by): string {
  const you = r.by === "owner";
  switch (r.resolution) {
    case QuestionResolution.ANSWERED: {
      const answers = r.answers.map((x) => [...x.selected, ...(x.text === "" ? [] : [x.text])].join(t("resolution.itemSeparator"))).join(t("resolution.separator"));
      return you ? t("resolution.answeredByYou", { answers }) : t("resolution.answeredBy", { name: name(r.by), answers });
    }
    case QuestionResolution.DECLINED:
      return you ? t("resolution.declinedByYou") : t("resolution.declinedBy", { name: name(r.by) });
    case QuestionResolution.TIMED_OUT:
      return t("resolution.timedOut");
    default:
      return t("resolution.withdrawn");
  }
}

// What the machine adds after a message's words, for its agent, listing the files that went with it
// (aide-machine/src/message.rs new_message).
const attachedList = "[Aide] Attached files, saved on this machine outside the worktree:";

/** A message's words as its writer wrote them: without the list of its files the machine added for the agent (工单 #143). */
export function userWords(text: string, attachments: number): string {
  if (attachments === 0) return text;
  const i = text.lastIndexOf(attachedList);
  return i < 0 ? text : text.slice(0, i).trimEnd();
}
