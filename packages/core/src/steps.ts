import type { SessionEvent, ToolCall } from "@aide/proto/session";
import { hourMinute, isYesterday, monthDay, sameDay, weekday, withinWeek } from "./calendar";
import { t } from "./i18n";
import type { TranscriptItem } from "./transcript";

// How the conversation shows what the agent did: consecutive tool calls as
// one step ("Read 3 files · Ran 2 commands"), each call in a few words
// ("Edited hello.txt"), and a time line only after a pause.

type ToolItem = Extract<TranscriptItem, { kind: "tool" }>;

/** A conversation row, with consecutive tool calls gathered into one group. */
export type Step = Exclude<TranscriptItem, ToolItem> | { kind: "tools"; seq: bigint; calls: ToolItem[] };

export function groupSteps(items: TranscriptItem[]): Step[] {
  const out: Step[] = [];
  for (const it of items) {
    const last = out.at(-1);
    if (it.kind !== "tool") out.push(it);
    else if (last?.kind === "tools") last.calls.push(it);
    else out.push({ kind: "tools", seq: it.seq, calls: [it] });
  }
  return out;
}

/** A finished turn's words (工单 #248): what was asked of it, its messages in order, and its whole reply. */
export type TurnText = { prompt: string; reply: string };

/**
 * Each finished turn's words, by the seq of its reply's last words: a turn that writes several times across its tool
 * calls is one reply, which ends there and copies as one (after hermesh #147). running: the last turn goes on.
 */
export function turnTexts(steps: Step[], running: boolean): Map<bigint, TurnText> {
  const out = new Map<bigint, TurnText>();
  let last: bigint | undefined;
  let asked: string[] = [];
  let said: string[] = [];
  const flush = () => {
    if (last !== undefined) out.set(last, { prompt: asked.join("\n\n"), reply: said.join("\n\n") });
    last = undefined;
    asked = [];
    said = [];
  };
  const words = (text: string, to: string[]) => text.trim() !== "" && to.push(text.replace(/^\n+|\n+$/g, ""));
  for (const it of steps) {
    if (it.kind === "agent") {
      last = it.seq;
      words(it.text, said);
    } else if (it.kind === "user") words(it.text, asked);
    else if (it.kind === "turnEnd" || it.kind === "turn" || it.kind === "rollback") flush();
  }
  if (!running) flush();
  return out;
}

/** A whole turn as one text to paste (工单 #248): what was asked, then the reply, each under its heading. */
export function turnCopyText(turn: TurnText, asked: string, replied: string): string {
  return turn.prompt === "" ? `${replied}\n\n${turn.reply}` : `${asked}\n\n${turn.prompt}\n\n${replied}\n\n${turn.reply}`;
}

/**
 * The agent's last words in each finished turn: a turn that writes several
 * times is one reply, which ends there. running: the last turn goes on.
 */
export function replyEnds(steps: Step[], running: boolean): Set<bigint> {
  return new Set(turnTexts(steps, running).keys());
}

/** The kinds of tool call with words of their own; any other is "other". */
const kinds = ["read", "search", "edit", "shell", "network", "mcp"] as const;
type VerbKind = (typeof kinds)[number] | "other";

function verbKind(call: ToolCall): VerbKind {
  return (kinds as readonly string[]).includes(call.kind) ? (call.kind as VerbKind) : "other";
}

/** The verb for a call: "Edited", "Running"; a denied call is "Denied". */
export function toolVerb(call: ToolCall, running: boolean): string {
  if (call.decision === "deny") return t("steps.deny.done");
  const k = verbKind(call);
  return running ? t(`steps.${k}.doing`) : t(`steps.${k}.done`);
}

/**
 * What a call acted on, without the agent's own tool name in front ("Write
 * hello.txt" is "hello.txt": the verb says it is an edit).
 */
export function toolObject(call: ToolCall): string {
  const s = call.summary.trim();
  if (s === "") return call.name;
  const m = /^([A-Za-z][\w-]*)\s+(.+)$/s.exec(s);
  if (m && (m[1].toLowerCase() === call.name.toLowerCase() || toolWords.has(m[1].toLowerCase()))) return m[2];
  return s;
}
const toolWords = new Set(["read", "write", "edit", "multiedit", "bash", "grep", "glob", "search", "fetch", "webfetch", "websearch", "ls", "list", "view", "create"]);

/** A group's line: "Read 3 files · Ran 2 commands", in the order the kinds first appear. */
export function stepSummary(calls: { call: ToolCall }[]): string {
  const counts = new Map<VerbKind | "deny", number>();
  for (const { call } of calls) {
    const k = call.decision === "deny" ? "deny" : verbKind(call);
    counts.set(k, (counts.get(k) ?? 0) + 1);
  }
  return [...counts].map(([k, count]) => t(`steps.${k}.count`, { count })).join(t("steps.separator"));
}

/** A turn's time line, shown only for the first turn and after a pause of half an hour: "Today 18:22", "Yesterday 09:05", "Fri 14:30", "Oct 3 14:30". */
export function turnTimeLine(at: Date, previous: Date | undefined, now: Date): string | null {
  if (previous && at.getTime() - previous.getTime() < 30 * 60_000) return null;
  const day = sameDay(at, now) ? t("time.today") : isYesterday(at, now) ? t("time.yesterday") : withinWeek(at, now) ? weekday(at) : monthDay(at);
  return `${day} ${hourMinute(at)}`;
}

// Stage checklist parser (工单 #209): parses leaf Markdown task lists (`[ ]`,
// `[/]`/`[-]`, `[x]`/`[X]`) and structured `update_steps` calls into live progress.

export interface ChecklistItem {
  title: string;
  status: "pending" | "running" | "complete" | "skipped" | "failed";
}

export interface StageChecklist {
  items: ChecklistItem[];
  completed: number;
  total: number;
  percent: number;
  status: "pending" | "running" | "complete" | "failed";
}

export function parseChecklist(markdown: string): ChecklistItem[] {
  const lines = String(markdown ?? "").split(/\r?\n/);
  const matches = lines.flatMap((line, index) => {
    const match = line.match(/^(\s*)(?:[-*+]|\d+[.)])\s+\[([ xX/\-])\]\s+(.+)/);
    if (!match) return [];
    const depth = match[1].replace(/\t/g, "  ").length;
    const status: ChecklistItem["status"] = /x/i.test(match[2]) ? "complete" : /[/\-]/.test(match[2]) ? "running" : "pending";
    const title = match[3].replace(/\*\*|`/g, "").trim();
    return title ? [{ index, depth, status, title }] : [];
  });
  // Count leaf tasks only so a parent checkbox and its children never count twice.
  return matches
    .filter((task, index) => !matches[index + 1] || matches[index + 1].depth <= task.depth)
    .map(({ title, status }) => ({ title, status }));
}

const updateStepStatusMap: Record<string, ChecklistItem["status"]> = {
  done: "complete",
  complete: "complete",
  completed: "complete",
  in_progress: "running",
  running: "running",
  pending: "pending",
  skipped: "skipped",
  failed: "failed",
};

export interface RawStepRecord {
  type?: string;
  step_index?: number;
  created_at?: string;
  tool_calls?: readonly {
    name?: string;
    args?: { steps?: unknown };
  }[];
}

export function parseUpdateSteps(steps: readonly RawStepRecord[] | null | undefined): {
  tasks: ChecklistItem[];
  updatedAtMs: number | null;
  stepIndex: number | null;
} {
  let latestTasks: ChecklistItem[] = [];
  let updatedAtMs: number | null = null;
  let stepIndex: number | null = null;
  if (!Array.isArray(steps)) return { tasks: latestTasks, updatedAtMs, stepIndex };
  for (const step of steps) {
    if (!step || (step.type && step.type !== "PLANNER_RESPONSE")) continue;
    const calls = Array.isArray(step.tool_calls) ? step.tool_calls : [];
    for (const call of calls) {
      const callName = typeof call?.name === "string" ? call.name : "";
      if (callName !== "update_steps" && !/(?:^|[:.])update_steps$/.test(callName)) continue;
      const rawSteps = call?.args?.steps;
      let parsed: unknown = null;
      if (Array.isArray(rawSteps)) {
        parsed = rawSteps;
      } else if (typeof rawSteps === "string") {
        try {
          const decoded: unknown = JSON.parse(rawSteps);
          if (Array.isArray(decoded)) parsed = decoded;
        } catch {
          continue;
        }
      }
      if (!Array.isArray(parsed)) continue;
      const items: ChecklistItem[] = [];
      for (const item of parsed) {
        if (!item || typeof item !== "object") continue;
        const rec = item as { title?: unknown; status?: unknown };
        const title = String(rec.title ?? "").trim();
        if (!title) continue;
        const rawStatus = typeof rec.status === "string" ? rec.status.trim().toLowerCase() : "";
        const status = updateStepStatusMap[rawStatus] ?? "pending";
        items.push({ title, status });
      }
      if (items.length === 0) continue;
      const parsedCreated = step.created_at ? Date.parse(step.created_at) : Number.NaN;
      latestTasks = items;
      updatedAtMs = Number.isFinite(parsedCreated) && parsedCreated > 0 ? parsedCreated : 0;
      stepIndex = typeof step.step_index === "number" && Number.isInteger(step.step_index) ? step.step_index : null;
    }
  }
  return { tasks: latestTasks, updatedAtMs, stepIndex };
}

function buildStageChecklist(items: ChecklistItem[]): StageChecklist | undefined {
  if (items.length < 2) return undefined;
  const total = items.length;
  const completed = items.filter((i) => i.status === "complete").length;
  const percent = Math.round((completed / total) * 100);
  const status: StageChecklist["status"] = items.some((i) => i.status === "failed")
    ? "failed"
    : completed === total
      ? "complete"
      : items.some((i) => i.status === "running") || completed > 0
        ? "running"
        : "pending";
  return { items, completed, total, percent, status };
}

/**
 * Scans the latest turn's agentMessage events (plus any update_steps toolCall
 * JSON and live streaming draft) and returns the latest checklist with >= 2 items.
 */
export function extractSessionChecklist(events: readonly SessionEvent[], draft = ""): StageChecklist | undefined {
  let start = 0;
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].kind.case === "rolledBack") {
      start = i + 1;
      break;
    }
    if (events[i].kind.case === "turnStarted") {
      start = i;
      break;
    }
  }
  let latest: ChecklistItem[] | undefined;
  for (let i = start; i < events.length; i++) {
    const ev = events[i];
    if (ev.kind.case === "agentMessage") {
      const parsed = parseChecklist(ev.kind.value.text);
      if (parsed.length >= 2) latest = parsed;
    } else if (ev.kind.case === "toolCall") {
      const c = ev.kind.value;
      if (c.name === "update_steps" || /(?:^|[:.])update_steps$/.test(c.name)) {
        const res = parseUpdateSteps([{ tool_calls: [{ name: "update_steps", args: { steps: c.summary } }] }]);
        if (res.tasks.length >= 2) latest = res.tasks;
      }
    }
  }
  if (draft && draft.trim() !== "") {
    const draftParsed = parseChecklist(draft);
    if (draftParsed.length >= 2) latest = draftParsed;
  }
  return latest ? buildStageChecklist(latest) : undefined;
}

