import { create } from "@bufbuild/protobuf";
import type { Machine } from "@aide/proto/local";
import type { Room, SilentBurnAlert } from "@aide/proto/machine";
import { FailureSchema, SessionStatus, type Session } from "@aide/proto/session";
import { codingAgentTitle } from "./agents";
import { bridgeReminders } from "./connections";
import { t } from "./i18n";
import { dateOf, displayTitle, isDue, isFailed, isPutOff, pendingQuestion } from "./sessions";
import { agoText, failureAdvice, failureTitle, tokensText } from "./text";
import { isInterruption } from "./transcript";

// What a session's change reaches the owner as: a new session, a question,
// a failure, a finished turn, the time it was put off to. Kept apart from the notification center so it can be checked.

/** A session as it was at the last look. */
export interface NoticeSnapshot {
  status: SessionStatus;
  turns: number;
  question: string;
  failed: boolean;
  due: boolean;
}

export function noticeSnapshot(s: Session): NoticeSnapshot {
  return {
    status: s.status,
    turns: s.progress?.turnCount ?? 0,
    question: pendingQuestion(s)?.questionId ?? "",
    failed: isFailed(s),
    due: s.later?.due ?? false,
  };
}

/** Each session's snapshot by its id; the first of a repeated id wins. */
export function noticeSnapshots(sessions: Session[]): Map<string, NoticeSnapshot> {
  const out = new Map<string, NoticeSnapshot>();
  for (const s of sessions) if (!out.has(s.sessionId)) out.set(s.sessionId, noticeSnapshot(s));
  return out;
}

export type NoticeKind = "started" | "question" | "failed" | "turnDone" | "later";

export interface NoticeItem {
  kind: NoticeKind;
  sessionId: string;
  title: string;
  body: string;
}

/**
 * The notices since the last look (previous: each session as it was).
 * A session seen for the first time tells about a question, and is new
 * when it was created at or after since (the first look: the sessions from
 * before, or of a machine coming back, are no news), by the second, which is
 * all a session's creation is kept to; one the owner started
 * is no news either (the owner just did). One the owner put off (稍后再看)
 * is quiet until it is due, which is told once, also at the first look.
 */
export function noticeDiff(
  previous: ReadonlyMap<string, NoticeSnapshot>,
  sessions: Session[],
  grant: (s: Session) => string,
  since?: Date,
): NoticeItem[] {
  const out: NoticeItem[] = [];
  const from = since && Math.floor(since.getTime() / 1000) * 1000;
  for (const s of sessions) {
    const before = previous.get(s.sessionId);
    const created = dateOf(s.createdAt);
    if (!before && from !== undefined && created && created.getTime() >= from && s.createdBy !== "owner") {
      out.push({
        kind: "started",
        sessionId: s.sessionId,
        title: displayTitle(s),
        body: t("notice.startedBody", { grant: grant(s), project: s.projectId, agent: codingAgentTitle(s.agent) }),
      });
    }
    if (isPutOff(s)) continue;
    if (isDue(s) && !before?.due) {
      out.push({ kind: "later", sessionId: s.sessionId, title: t("later.title"), body: displayTitle(s) });
      continue;
    }
    const q = pendingQuestion(s);
    if (q && q.questionId !== before?.question) {
      const text = q.items[0]?.text ?? "";
      out.push({
        kind: "question",
        sessionId: s.sessionId,
        // The owner's own session: its coding agent asks.
        title: t("notice.questionTitle", { grant: s.createdBy === "owner" ? codingAgentTitle(s.agent) : grant(s) }),
        body: t("notice.questionBody", { title: displayTitle(s), text }),
      });
    }
    if (!before) continue;
    const turns = s.progress?.turnCount ?? 0;
    if (isFailed(s) && !before.failed) {
      const f = s.progress?.lastFailure ?? create(FailureSchema);
      out.push({
        kind: "failed",
        sessionId: s.sessionId,
        title: t("notice.failedTitle", { title: displayTitle(s), failure: failureTitle(f.kind) }),
        body: t("notice.failedBody", { grant: grant(s), agent: codingAgentTitle(s.agent), project: s.projectId, advice: failureAdvice(f, codingAgentTitle(s.agent), s.agent) }).trimEnd(),
      });
    } else if (
      s.status === SessionStatus.IDLE &&
      !isFailed(s) &&
      !isInterruption(s.progress?.lastFailure) &&
      turns > before.turns &&
      before.status !== SessionStatus.IDLE
    ) {
      const d = s.progress?.diffStat;
      const files = d?.filesChanged ?? 0;
      out.push({
        kind: "turnDone",
        sessionId: s.sessionId,
        title: t("notice.turnDoneTitle", { title: displayTitle(s), turn: turns }),
        body:
          files === 0
            ? t("notice.noChanges")
            : t("notice.changes", { count: files, insertions: d?.insertions ?? 0, deletions: d?.deletions ?? 0 }),
      });
    }
  }
  return out;
}

/** What a desktop tells a session's machine of a question it told the owner of (MarkSessionSeen). */
export interface QuestionAck {
  sessionId: string;
  questionId: string;
  present: boolean;
}

/**
 * What a desktop has to tell the machines of the questions it told the owner of (told: their question ids), the owner
 * at it now or not (present): each one its machine does not have yet (docs/session-states.md §7). Phones hold back a
 * question a desktop told of, for a while, and for good once the owner was there. A machine that keeps nothing seen
 * (an older one) is told nothing.
 */
export function questionAcks(sessions: Session[], told: ReadonlySet<string>, present: boolean): QuestionAck[] {
  const out: QuestionAck[] = [];
  for (const s of sessions) {
    const q = pendingQuestion(s);
    if (!q || !s.seen || !told.has(q.questionId)) continue;
    const has = s.seen.questionId === q.questionId;
    if (!has || (present && !s.seen.questionPresent)) out.push({ sessionId: s.sessionId, questionId: q.questionId, present });
  }
  return out;
}

/** The notices the owner can switch off in settings, by their settings key. */
export interface NoticePrefs {
  notifyStarted: boolean;
  notifyQuestion: boolean;
  notifyFailed: boolean;
  notifyTurnDone: boolean;
}

/**
 * The notices the owner wants. A preference not set yet counts as on for
 * new sessions, questions and failures, off for finished turns. One put
 * off and due is always told: the owner set that time.
 */
export function filterNotices(items: NoticeItem[], prefs: Partial<NoticePrefs>): NoticeItem[] {
  return items.filter((item) => {
    switch (item.kind) {
      case "started":
        return prefs.notifyStarted ?? true;
      case "question":
        return prefs.notifyQuestion ?? true;
      case "failed":
        return prefs.notifyFailed ?? true;
      case "turnDone":
        return prefs.notifyTurnDone ?? false;
      case "later":
        return true;
    }
  });
}


// Rooms (工单 #69) and quiet bots (工单 #70).

/** What a room was at the last look: its unread count, and when its host last told of it. */
export interface RoomSnapshot {
  unread: number;
  noticeAt: number;
}

export function roomSnapshots(rooms: readonly Room[]): Map<string, RoomSnapshot> {
  return new Map(rooms.map((r) => [r.roomId, { unread: r.unread, noticeAt: Number(r.noticeAt?.seconds ?? 0n) }]));
}

export interface RoomNotice {
  roomId: string;
  hostMachineId: string;
  title: string;
  body: string;
}

/**
 * A room to tell the owner of (工单 #69): its host told of it anew (a result handed in, the round limit, a member
 * naming the owner, a member quiet two minutes), or more in it is unread than before. Nothing at the first look
 * (before undefined), and nothing for the room whose page is open: what is in front is read, not told of.
 */
export function roomNotices(before: ReadonlyMap<string, RoomSnapshot> | undefined, rooms: readonly Room[], open: string): RoomNotice[] {
  if (!before) return [];
  const out: RoomNotice[] = [];
  for (const r of rooms) {
    if (r.roomId === open) continue;
    const was = before.get(r.roomId) ?? { unread: 0, noticeAt: 0 };
    const at = Number(r.noticeAt?.seconds ?? 0n);
    if (at > was.noticeAt && r.notice) out.push({ roomId: r.roomId, hostMachineId: r.hostMachineId, title: r.name, body: r.notice });
    else if (r.unread > was.unread) out.push({ roomId: r.roomId, hostMachineId: r.hostMachineId, title: r.name, body: r.lastLine || t("notice.roomNew") });
  }
  return out;
}

/** How long a bot handed work may show no sign of life before the owner is told, once (工单 #70). */
export const QUIET_AFTER_MS = 2 * 60 * 1000;

/**
 * Sessions whose turn started QUIET_AFTER_MS ago or more with nothing from the agent since (工单 #70): each such turn
 * once (its key, "<session>@<turn start>", in told), never again once the agent stirred or the turn ended. Not one put off.
 */
export function quietSessions(sessions: readonly Session[], now: Date, told: ReadonlySet<string>): { session: Session; key: string }[] {
  const out: { session: Session; key: string }[] = [];
  for (const s of sessions) {
    if (s.status !== SessionStatus.RUNNING && s.status !== SessionStatus.PREPARING && s.status !== SessionStatus.QUEUED) continue;
    if (isPutOff(s)) continue;
    // A turn under way says when it started; one not started yet (queued, preparing) dates from the session.
    const started = dateOf(s.progress?.turnStartedAt) ?? (s.status === SessionStatus.RUNNING ? undefined : dateOf(s.createdAt));
    if (!started || now.getTime() - started.getTime() < QUIET_AFTER_MS) continue;
    const last = dateOf(s.progress?.lastEventAt);
    if (last && last > started) continue;
    const key = `${s.sessionId}@${started.getTime()}`;
    if (!told.has(key)) out.push({ session: s, key });
  }
  return out;
}

// Background silent quota burn alerts (工单 #215): unattended sessions or safety monitor escalations.

export interface SilentBurnEntry {
  machineId: string;
  machineName: string;
  alert: SilentBurnAlert;
  key: string;
}

export function silentBurnsOf(machines: readonly Machine[]): SilentBurnEntry[] {
  const out: SilentBurnEntry[] = [];
  for (const m of machines) {
    for (const alert of m.status?.silentBurns ?? []) {
      const since = Number(alert.unattendedSince?.seconds ?? 0n);
      out.push({
        machineId: m.machineId,
        machineName: m.machineName,
        alert,
        key: `${m.machineId}:${alert.sessionId}:${alert.kind}:${since}`,
      });
    }
  }
  return out;
}

/**
 * What a silent burn alert says, in words (工单 #243): what is using quota, the evidence (when it was last at it,
 * what it used meanwhile) and, apart, what the session's finished turns used, which is no background use. The
 * machine's own detail is English for logs; this is what screens show.
 */
export interface SilentBurnText {
  /** What is happening. */
  what: string;
  /** The evidence: when it was last active, and what it used in the background (or that it reports none). */
  evidence: string;
  /** The session's finished turns' own use, said as such; "" when none. */
  turnUse: string;
  /** Its agent process, when known to be running still. */
  process: string;
}

function usdText(n: number): string {
  return `~$${n.toFixed(n < 0.01 ? 4 : 2)}`;
}

export function silentBurnText(alert: SilentBurnAlert, now: Date): SilentBurnText {
  const since = dateOf(alert.unattendedSince);
  const last = dateOf(alert.lastActivityAt);
  const lastText = last ? t("silentBurn.lastActivity", { ago: agoText(last, now) }) : "";
  const used = alert.burnedInputTokens + alert.burnedOutputTokens;
  const cost = alert.costUsd > 0 ? ` · ${usdText(alert.costUsd)}` : "";
  const turnTokens = alert.turnInputTokens + alert.turnOutputTokens;
  const turnUse =
    turnTokens > 0n ? t("silentBurn.turnUse", { tokens: tokensText(turnTokens) }) + (alert.turnCostUsd > 0 ? ` · ${usdText(alert.turnCostUsd)}` : "") : "";
  const process = alert.agentProcess ? t("silentBurn.processAlive") : "";
  switch (alert.kind) {
    case "background_activity":
      return {
        what: t("silentBurn.backgroundWhat", { count: Math.max(1, alert.wakes) }),
        evidence: [lastText, used > 0n ? t("silentBurn.backgroundUsed", { tokens: tokensText(used) }) + cost : t("silentBurn.backgroundUnreported")]
          .filter(Boolean)
          .join(" · "),
        turnUse,
        process,
      };
    case "safety_monitor":
      return {
        what: t("silentBurn.safetyWhat", { count: alert.burnedTurns }),
        evidence: [since ? t("silentBurn.safetySince", { ago: agoText(since, now) }) : "", alert.detail].filter(Boolean).join(" · "),
        turnUse: "",
        process,
      };
    default:
      return {
        what: since ? t("silentBurn.runningWhat", { ago: agoText(since, now) }) : t("silentBurn.runningWhatPlain"),
        evidence: [lastText, alert.burnedTurns > 0 ? t("silentBurn.runningUsed", { count: alert.burnedTurns, tokens: tokensText(used) }) + cost : ""]
          .filter(Boolean)
          .join(" · "),
        turnUse,
        process,
      };
  }
}

export interface SilentBurnNotice {
  key: string;
  sessionId: string;
  title: string;
  body: string;
}

export function silentBurnNotices(machines: readonly Machine[], told: ReadonlySet<string>): SilentBurnNotice[] {
  const out: SilentBurnNotice[] = [];
  for (const entry of silentBurnsOf(machines)) {
    if (told.has(entry.key)) continue;
    const { alert } = entry;
    const said = silentBurnText(alert, new Date());
    out.push({
      key: entry.key,
      sessionId: alert.sessionId,
      title: t("notice.silentBurnTitle", { agent: codingAgentTitle(alert.agent || "antigravity") }),
      body: t("notice.silentBurnBody", { title: alert.title || alert.sessionId, what: said.what, evidence: said.evidence }),
    });
  }
  return out;
}

/**
 * DSH's Aide plugin out of date on a machine (工单 #283): the owner's one reminder of it, told once for the moment the
 * machine found it so (bridgeReminders' key). after: a moment before it is from before this look began (the app
 * started, aided started again): the owner sees it in Needs You, not told again. One the machine found no moment for
 * (an older machine) is not told.
 */
export type BridgeOutdatedNotice = { key: string; machineId: string; title: string; body: string };

export function bridgeOutdatedNotices(machines: readonly Machine[], told: ReadonlySet<string>, after?: Date): BridgeOutdatedNotice[] {
  const out: BridgeOutdatedNotice[] = [];
  for (const r of bridgeReminders(machines)) {
    if (!r.since || told.has(r.key) || (after && r.since.getTime() < after.getTime())) continue;
    out.push({
      key: r.key,
      machineId: r.machine.machineId,
      title: t("notice.bridgeOutdatedTitle", { machine: r.machine.machineName }),
      body: r.version && r.latest ? t("notice.bridgeOutdatedBody", { version: r.version, latest: r.latest }) : t("notice.bridgeOutdatedBodyBare"),
    });
  }
  return out;
}
