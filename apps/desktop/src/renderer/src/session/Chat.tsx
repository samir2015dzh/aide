import { createContext, memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { Client, Machine } from "@aide/proto/local";
import { Workspace } from "@aide/proto/identity";
import {
  FailureKind, MessageRoute, SessionLink, SessionStatus,
  type AttachmentInfo, type CacheWarmupEvent, type Failure, type ForwardedInfo, type QueuedMessage, type Session, type SessionEvent, type SessionRescued, type ToolCall, type ToolResult, type TurnCompleted,
} from "@aide/proto/session";
import {
  agoText, autoAllowTrace, checkpoints, clockText, codingBotState, dateOf, displayTitle, elapsedSeconds, codingAgentTitle, createdDate, currentTurn,
  extractSessionChecklist, failureAdvice, failureHeadline, groupSteps, hasPermissionPresets, isActive, isArchivable, isFailed,
  interrupter, isInterruption, isInterruptible, modeChoice, modeLabel, modelEfforts, pendingQuestion, phaseText, resolutionTitle, statusTitle, stepSummary, toolObject, toolSummary, toolVerb, transcript,
  turnStartedAt, turnTimeLine, durationText, lostDuring, stateLine, t as coreT, listedModel, attachmentKind, sizeText,
  type OutboxMessage, type StageChecklist, type Step, type TurnText, type Deliverable,
  deliverableFile, replyDeliverables, turnCopyText, turnTexts, backgroundStoppedLine, backgroundStoppedTitle, wokenTitle,
  modelSwitchHelps, retryableFailure, userWords, withContext,
  withCatalogModels,
} from "@aide/core";
import { AgentLogo, Mark, agentName } from "@aide/ui";
import { consumeSessionJump, peekSessionJump, subscribeSessionJump } from "../agy/searchJump";
import { local } from "../api";
import { StatusDot, useStateView } from "../components";
import { formatCompactTokens } from "../composerTelemetry";
import { followOutbox, loadNotes, markNotesSent, notesToSend, pendingNotesForMessage, saveNotes } from "../diffNotes";
import { useGoes } from "../glide";
import { Icon } from "../icons";
import { HEAVY_ROWS, releaseAfterLeaving } from "../memory";
import { keys } from "../platform";
import { archive, unarchive } from "../Sidebar";
import { grantLabel, machineName } from "../names";
import { ContinueBanner, ContinuedFrom } from "../ContinueOn";
import { useElsewhere } from "../MachineTag";
import { ReadOnlyFoot, RunNow, StopButton } from "../SessionHead";
import { ParamPill, type Param } from "../bots/ParamPill";
import { ClaudeLogin, claudeLoginWaiting } from "../Connections";
import { Composer, attachmentsOf, useAttachments, type ComposerState } from "../bots/Composer";
import { useSessionDraft } from "./followDraft";
import { PagePreviewButton } from "./PagePreview";
import { afterSend } from "./drafts";
import { useLiveDraft, type Earlier, type LiveDraft, type ReadFailure } from "./events";
import { CacheStatusSlot, ComposerTelemetry } from "../bots/ComposerTelemetry";
import { effortMark, modelFace, modelOptions } from "../modelOptions";
import { Picker, type PickerOption } from "../Picker";
import { errorText, useNow, useStore } from "../store";
import { useSendKey } from "../sendKey";
import { sessionCommands, sessionParams } from "./compose";
import { ChatCommandsBar, useChatCommands } from "./SessionExtras";
import { confirmFork, confirmRollback, interrupt } from "./actions";
import { OpenInChanges } from "./Changes";
import { copyText } from "./content";
import { Find, type ConversationView } from "./Find";
import { lineOver, newFrom, readTo, type ReadBefore } from "./newLine";
import { usePrefill } from "./prefill";
import { Code } from "./Code";
import { Markdown } from "./Markdown";
import { partialOutput, useToolOutput } from "./output";
import { QuestionPanel } from "./Question";
import { ContentScope, useContentSession } from "./scope";
import { desktopOutbox, useSessionOutbox } from "./outbox";
import { useRowState } from "./useRowState";
import { TurnRail } from "./TurnRail";
import { TurnSteps } from "./TurnSteps";
import { tookText } from "./took";
import { drawnLines, folds } from "./userFold";
import { useVirtualRows, type VirtualRow } from "./useVirtualRows";
import { ToBottomButton, glideToEnd, useUnread } from "./FollowEnd";
import { AT_END, AWAY, sentAnew } from "./followEndLogic";
import { rememberSent, retryPictures, usePicture } from "./sentFiles";
import { Lightbox, PicturesContext, ReplyContext, shownPictures } from "./Picture";
import { ResetTimes, RetryAt } from "./ResetTimes";
import { freshModels } from "../agents";
import { motionOff } from "../motion";
import { SendWayChooser, WayLabel, useSendWay } from "./SendWay";
/**
 * The conversation, newest at the bottom, ending with the reply the agent is
 * still writing (draft); while a turn is live, the control area sits over
 * its bottom edge. A long one starts partway (`earlier`): what is before comes in above as the person scrolls up (工单 #308).
 * covered: something else of its page is over it (its changes, its statistics).
 */
export function Chat({ s, events, drafting, live: liveDraft, failed, earlier, covered = false }: { s: Session; events: SessionEvent[]; drafting: boolean; live: LiveDraft; failed?: ReadFailure; earlier?: Earlier; covered?: boolean }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const grant = grantLabel(st, s);
  // A session the owner started takes the owner's messages, here (docs/technical-design.md §3.4).
  const mine = s.createdBy === "owner";
  const writing = mine && s.status !== SessionStatus.ARCHIVED;
  // Who goes on with it, in a sentence.
  const who = mine ? t("chat.you") : grant;
  const running = isActive(s);
  const items = useMemo(() => groupSteps(transcript(events, running)), [events, running]);
  // The checklist of the stored events; the reply being written may give a newer one (ChecklistTop, 工单 #291 #26).
  const storedChecklist = useMemo(() => extractSessionChecklist(events), [events]);
  const pictures = useMemo(() => shownPictures(events), [events]);
  // Each finished turn's words, by its reply's last: what it copies, and what its reply hands over (工单 #248).
  const turns = useMemo(() => turnTexts(items, running), [items, running]);
  const live = isInterruptible(s);
  // Each turn's prompt can roll the session back to before it, while no turn runs (not in place: no snapshots there),
  // and only when the provider truthfully declares rollback capability (工单 #110 / #112 / #113).
  const points = useMemo(() => checkpoints(items), [items]);
  const lastTurn = s.progress?.turnCount ?? 0;
  const agentCaps = st.machines.find((m) => m.machineId === s.machineId)?.status?.agents.find((x) => x.name === s.agent)?.capabilities;
  const canRollback = agentCaps ? agentCaps.rollback : true;
  const rollable = canRollback && s.workspace !== Workspace.IN_PLACE && (s.status === SessionStatus.IDLE || s.status === SessionStatus.CRASHED);
  // Worktree sessions fork on a snapshot branch; Antigravity sessions branch while sharing the workspace (#206).
  // Non-Antigravity IN_PLACE sessions have no per-turn snapshots, so they offer neither rollback nor fork.
  const forkable = s.workspace !== Workspace.IN_PLACE || s.agent === "antigravity";
  const shareWorkspace = s.agent === "antigravity";
  // The session's current failure is told once, at the end; the rows leave it out.
  const failure = s.progress?.lastFailure;
  const current = isFailed(s) ? failure : undefined;
  // Each row with what it shows worked out from all the items; rows that would draw nothing are left out, as an
  // empty row in the list would still take a gap. The reply being written is the row its stored message will be
  // (the next event's), so finishing it keeps its code, tables and diagrams as they are.
  const partial = earlier !== undefined;
  const settled = useMemo(() => rowsOf(items, turns, current, partial), [items, turns, current?.kind, current?.message, partial]);
  const next = (events.at(-1)?.seq ?? 0n) + 1n;
  // The reply being written is one row whose words it reads itself (AgentRowText): the list changes only as it starts
  // and ends, not with each word (工单 #291 #26).
  const rows = useMemo(() => (drafting ? [...settled, draftRow(next)] : settled), [settled, drafting, next]);

  // The person's own messages, by row (in a session an agent started, each prompt): what TurnSteps and TurnRail go between.
  const isOwn = (it: Step) => it.kind === "user" && (!mine || it.from === "" || it.from === "owner");
  const own = useMemo(() => rows.flatMap((r, i) => (isOwn(r.it) ? [i] : [])), [rows, mine]); // eslint-disable-line react-hooks/exhaustive-deps

  // What is new since the person last read it, as the page opened: a line over its first row (newLine.ts), for as long
  // as the page is open. Undefined until the conversation is read that far; null: nothing is.
  const [was] = useState<ReadBefore>(() => ({ turns: s.seen?.turns ?? 0, turnCount: lastTurn, to: readTo(s.sessionId), last: s.progress?.lastEventSeq ?? 0n }));
  const [line, setLine] = useState<string | null>();
  const newsFrom = line === undefined && events.length > 0 && events.at(-1)!.seq >= was.last ? newFrom(events, partial, was) : "unread";
  useLayoutEffect(() => {
    if (newsFrom === "unread" || newsFrom === "earlier") return;
    setLine((newsFrom !== undefined && lineOver(rows.map((r) => ({ key: r.key, seq: r.it.seq, kind: r.it.kind, own: isOwn(r.it) })), newsFrom, was.last)) || null);
  }, [newsFrom]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (newsFrom === "earlier" && earlier?.state === "idle") earlier.load();
  }, [newsFrom, earlier?.state]); // eslint-disable-line react-hooks/exhaustive-deps

  // Cross-session search jump-to-match (#208).
  const [jumpNonce, setJumpNonce] = useState(() => peekSessionJump(s.sessionId)?.nonce ?? 0);
  useEffect(
    () =>
      subscribeSessionJump(() => {
        const p = peekSessionJump(s.sessionId);
        if (p) setJumpNonce(p.nonce);
      }),
    [s.sessionId],
  );
  const [awaited, setAwaited] = useState<bigint>();
  const [jumpTarget, setJumpTarget] = useState<{ key: string; nonce: number }>();
  useEffect(() => {
    const pending = peekSessionJump(s.sessionId);
    // It may be in what is not read yet: read back to it first (a turn is counted from the conversation's start).
    const at = pending && (pending.eventSeq ?? (pending.turn ? 1n : undefined));
    setAwaited(at);
    if (!pending || rows.length === 0 || (partial && at !== undefined && events[0].seq > at)) return;
    let matched: ChatRow | undefined;
    if (pending.eventSeq !== undefined) {
      matched =
        rows.find(
          (r) =>
            r.it.seq === pending.eventSeq ||
            (r.it.kind === "tools" && r.it.calls.some((c) => c.seq === pending.eventSeq || c.resultSeq === pending.eventSeq)),
        ) ?? rows.findLast((r) => r.it.seq <= pending.eventSeq!);
    } else if (pending.turn !== undefined && pending.turn > 0) {
      let seenTurns = 0;
      for (const it of items) {
        if (it.kind === "user") {
          seenTurns++;
          if (seenTurns === pending.turn) {
            matched = rows.find((r) => r.it.seq >= it.seq);
            break;
          }
        }
      }
    }
    if (matched) {
      consumeSessionJump(s.sessionId);
      setAwaited(undefined);
      setJumpTarget({ key: matched.key, nonce: pending.nonce });
    }
  }, [s.sessionId, rows, items, jumpNonce]); // eslint-disable-line react-hooks/exhaustive-deps

  const editResend = async (turn: number, edited: string) => {
    try {
      const forked = (
        await local.forkSession({
          sessionId: s.sessionId,
          turn,
          prompt: edited,
          idempotencyKey: crypto.randomUUID(),
          shareWorkspace,
        })
      ).session;
      if (forked) {
        if (s.createdBy === "owner") {
          try {
            localStorage.setItem(`bot-conv:m:${s.machineId}/${s.agent}`, forked.sessionId);
          } catch {
            // Storage unavailable: leave previous pointer untouched.
          }
        }
        st.show(t("actions.forked", { title: displayTitle(forked) }));
        st.select(forked.sessionId, forked);
      }
    } catch (e) {
      st.fail(e);
      throw e;
    }
  };

  const outbox = useSessionOutbox(s.sessionId);
  // Those the machine has waiting for the next turn show as it says them (QueuedRows), on every device alike.
  const waiting = new Set(s.queuedMessages.flatMap((q) => q.clientMessageIds));
  const unsent = outbox.filter((it) => !waiting.has(it.id));
  // The person's own message, sent from here: back to the end with it, however far up they were (所有者裁定
  // 2026-12-04, 工单 #241). Only one new since this conversation opened; another conversation's are not.
  const queued = useRef<{ id: string; ids: ReadonlySet<string> } | null>(null);
  const [sent, setSent] = useState(0);
  useEffect(() => {
    const ids = outbox.map((it) => it.id);
    const was = queued.current?.id === s.sessionId ? queued.current.ids : null;
    queued.current = { id: s.sessionId, ids: new Set(ids) };
    if (sentAnew(was, ids)) setSent((n) => n + 1);
  }, [s.sessionId, outbox]);
  const machineConnected = Boolean(st.machines.find((m) => m.machineId === s.machineId)?.online);
  useEffect(() => {
    desktopOutbox().reconcile(s.sessionId, events);
  }, [s.sessionId, events]);
  // Whether a sent message reached the session shows in the events after it: they are read back to it before it can be said not to have (工单 #308).
  const sentAfter = useMemo(() => {
    const after = outbox.filter((it) => it.status === "sent").map((it) => BigInt(it.afterSeq ?? 0) + 1n);
    return after.length ? after.reduce((a, b) => (b < a ? b : a)) : undefined;
  }, [outbox]);
  const shownBackTo = (seq: bigint | undefined) => !partial || seq === undefined || (events[0]?.seq ?? 0n) <= seq;
  // Find (⌘F) searches all of it.
  const [readAll, setReadAll] = useState(false);
  const wanted = !shownBackTo(sentAfter) ? sentAfter : !shownBackTo(awaited) ? awaited : readAll && partial ? 1n : undefined;
  useEffect(() => {
    if (wanted !== undefined && earlier?.state === "idle") earlier.reach(wanted);
  }, [wanted, earlier?.state]); // eslint-disable-line react-hooks/exhaustive-deps
  const caughtUp = (events.at(-1)?.seq ?? 0n) >= (s.progress?.lastEventSeq ?? 0n) && shownBackTo(sentAfter);
  const idleAndEmpty =
    machineConnected &&
    caughtUp &&
    (s.status === SessionStatus.IDLE || s.status === SessionStatus.CRASHED || s.status === SessionStatus.ARCHIVED);
  const oldestSentMs = useMemo(() => {
    let min = Infinity;
    for (const it of outbox) {
      if (it.status !== "sent") continue;
      const ms = Date.parse(it.updatedAt);
      const t = Number.isNaN(ms) ? 0 : ms;
      if (t < min) min = t;
    }
    return min;
  }, [outbox]);
  useEffect(() => {
    if (!idleAndEmpty || !Number.isFinite(oldestSentMs)) return;
    const graceMs = 5000;
    const wait = Math.max(0, oldestSentMs + graceMs - Date.now());
    const id = setTimeout(() => {
      desktopOutbox().reconcileIdle(s.sessionId, true, t("chat.outbox.failed"), graceMs);
    }, wait);
    return () => clearTimeout(id);
  }, [s.sessionId, idleAndEmpty, oldestSentMs, t]);
  useEffect(() => {
    if (machineConnected) void desktopOutbox().flushSession(s.sessionId);
  }, [s.sessionId, machineConnected]);
  // Nothing of a conversation that has events yet: they are still on their way, or can't come.
  const unread = items.length === 0 && !drafting && outbox.length === 0 && (s.progress?.lastEventSeq ?? 0n) > 0n;
  const parent = s.forkedFromSessionId ? st.sessions.find((x) => x.sessionId === s.forkedFromSessionId) : undefined;
  const parentTitle = parent ? displayTitle(parent) : s.forkedFromSessionId.slice(0, 8);
  const lineageKey = s.forkNative
    ? s.forkedFromTurn > 0
      ? "chat.branchedNative"
      : "chat.branchedNativeBase"
    : s.forkedFromTurn > 0
      ? "chat.branchedReconstructed"
      : "chat.branchedReconstructedBase";
  const hasRescuedEvent = items.some((x) => x.kind === "rescued");

  return (
    <ContentScope value={s.sessionId}>
      <LiveDraftContext.Provider value={liveDraft}>
      <PicturesContext.Provider value={pictures}>
      <ChatFrame
        rows={rows}
        initial={rowHeights}
        label={t("chat.log")}
        follow={s.status}
        sent={sent}
        top={
          <>
            <ContinueBanner s={s} />
            <ChecklistTop key={s.sessionId} stored={storedChecklist} drafting={drafting} />
          </>
        }
        jump={jumpTarget}
        opens={awaited === undefined && !jumpTarget ? (line ?? undefined) : undefined}
        over={(view) => (
          <>
            <Find rows={rows} earlier={earlier} view={view} covered={covered} onReadAll={setReadAll} />
            <TurnSteps rows={rows} mine={own} earlier={earlier} view={view} covered={covered} />
            <TurnRail items={items} rows={rows} mine={own} isOwn={isOwn} count={lastTurn} earlier={earlier} view={view} covered={covered} live={live} asks={s.status === SessionStatus.WAITING_INPUT} />
          </>
        )}
        unread={unread ? <Unread s={s} failed={failed} /> : undefined}
        earlier={earlier}
        head={
          <>
            {/* Moved to another machine (工单 #250): the note over the conversation says so, and where it goes on. */}
            {s.forkedFromSessionId !== "" && (
              <div className="anote lineage-note" data-testid="session-lineage">
                <Icon name="branch" className="sm" />
                <span>{t(lineageKey, { title: parentTitle, turn: s.forkedFromTurn })}</span>
                <button type="button" className="link" onClick={() => st.select(s.forkedFromSessionId)}>
                  {t("chat.openOriginal")}
                </button>
              </div>
            )}
            <ContinuedFrom s={s} />
            {s.rescuedFromSessionId !== "" && !hasRescuedEvent && (
              <div className="anote lineage-note" data-testid="session-rescued-link">
                <Icon name="retry" className="sm" />
                <span>{t("chat.rescuedLinkOnly")}</span>
                <button type="button" className="link" onClick={() => st.select(s.rescuedFromSessionId)}>
                  {t("chat.openOriginal")}
                </button>
              </div>
            )}
            {!writing && s.cacheStatus && (
              <div className="anote">
                <CacheStatusSlot s={s} cs={s.cacheStatus} />
              </div>
            )}
          </>
        }
        row={(r) => {
          const at = points.get(r.it.seq);
          const prompt = r.it.kind === "user" ? r.it.text : "";
          // Addressed by the message's own event (its durable id, 工单 #248 after dsh-rewind), not by the turn number shown.
          const rollback = rollable && at !== undefined && at < lastTurn ? () => confirmRollback(st, s.sessionId, displayTitle(s), at, lastTurn, prompt, r.it.seq) : undefined;
          const fork = forkable && at !== undefined && at <= lastTurn ? () => confirmFork(st, s.sessionId, at, prompt, shareWorkspace) : undefined;
          const onEditResend = forkable && at !== undefined && at <= lastTurn && r.it.kind === "user" ? (edited: string) => editResend(at, edited) : undefined;
          const row = <Row it={r.it} rowKey={r.key} end={r.end} turn={r.turn} live={r.live} sessionId={s.sessionId} clients={st.clients} grant={r.past ? "" : who} starter={s.createdBy} previous={r.previous} rollback={rollback} fork={fork} editResend={onEditResend} />;
          if (r.key !== line) return row;
          return (
            <>
              <div className="newfrom" role="separator" aria-label={t("chat.newFrom")}><span>{t("chat.newFrom")}</span></div>
              {row}
            </>
          );
        }}
        foot={
          <>
            {s.queuedMessages.length > 0 && <QueuedRows items={s.queuedMessages} starter={s.createdBy} clients={st.clients} />}
            {unsent.length > 0 && <OutboxRows items={unsent} />}
            <Stale s={s} behind={(events.at(-1)?.seq ?? 0n) < (s.progress?.lastEventSeq ?? 0n)} failed={failed} />
            {isFailed(s) && (failure || s.error !== "" || s.status === SessionStatus.CRASHED) && <Failed s={s} failure={failure} grant={who} />}
            {s.status === SessionStatus.IDLE && !isFailed(s) && !isInterruption(failure) && items.length > 0 && <DoneLine text={mine ? t("chat.turnDoneYou") : t("chat.turnDone", { grant })} />}
          </>
        }
        live={live}
        control={live && (!writing || pendingQuestion(s)) ? (onHeight, lift, jumpToEnd) => <ControlArea s={s} grant={grant} events={events} onHeight={onHeight} lift={lift} jumpToEnd={jumpToEnd} boxed={writing} /> : undefined}
        mergeJump={live && !writing && !pendingQuestion(s)}
        dock={
          writing
            ? (onHeight) => <MessageBox s={s} events={events} drafting={drafting} live={live} onHeight={onHeight} />
            : s.status === SessionStatus.ARCHIVED && s.continuedToSessionId === ""
              ? (onHeight) => <ArchivedFoot s={s} onHeight={onHeight} />
              : undefined
        }
      />
      </PicturesContext.Provider>
      </LiveDraftContext.Provider>
    </ContentScope>
  );
}

/**
 * A conversation's frame, as a session's page has it: its rows, newest
 * at the bottom, only those near what is in sight drawn (useVirtualRows, docs/desktop-performance.md §7), between
 * `head` and `foot`; `unread` in their place while there is nothing to show. It opens at its end and stays there as
 * it grows (or `follow` changes) unless the person scrolled up; scrolled well up, a button takes them back down,
 * counting the messages that came in meanwhile (工单 #241).
 * `live`: a turn is. `control`, while one is, sits over its bottom edge; `dock` (a message box) under it, at the very bottom.
 * `over`: over its top edge, what goes about in it (Find, TurnSteps, TurnRail).
 * `opens`: the row it opens at in place of its end, when more than a screen comes after it.
 */
export function ChatFrame<R extends VirtualRow>({ rows, initial, label, row, top, head, foot, unread, earlier, control, live = control !== undefined, mergeJump = false, dock, follow, sent = 0, jump, opens, over }: {
  rows: R[];
  initial: Record<string, number>;
  label: string;
  row: (r: R) => ReactNode;
  top?: ReactNode;
  head?: ReactNode;
  foot?: ReactNode;
  unread?: ReactNode;
  /** What is before the rows, not read yet: asked for as they near the top; `head` shows once there is none. */
  earlier?: Earlier;
  control?: (onHeight: (h: number) => void, lift: number, jumpToEnd: { away: boolean; unread: number; toEnd: () => void }) => ReactNode;
  live?: boolean;
  /** When true, the live jump-to-bottom button merges into the live control dock instead of stacking a second pill. */
  mergeJump?: boolean;
  dock?: (onHeight: (h: number) => void) => ReactNode;
  follow?: unknown;
  /** Bumped when the person sends a message from here: back to the end, following again. */
  sent?: number;
  jump?: { key: string; nonce: number };
  opens?: string;
  over?: (view: ConversationView) => ReactNode;
}) {
  const scroll = useRef<HTMLDivElement>(null);
  // The scroller and the list as elements too, for the window (useVirtualRows): set once, by refs that do not change.
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const [list, setList] = useState<HTMLDivElement | null>(null);
  const scrollRef = useCallback((el: HTMLDivElement | null) => {
    scroll.current = el;
    setScroller(el);
  }, []);
  const [ctlHeight, setCtlHeight] = useState(0);
  const [dockHeight, setDockHeight] = useState(0);
  // What sits over the conversation's bottom edge: the control area while a turn is live, over the dock.
  const bottom = (control ? ctlHeight : 0) + (dock ? dockHeight : 0);
  const virtual = useVirtualRows({ scroller, list, rows, initial });

  // Follow the conversation: open at its end, and stay there as it grows unless the person scrolled up;
  // scrolled well up, a button takes them back down, counting what came in meanwhile (工单 #241).
  const atEnd = useRef(true);
  const lastTop = useRef(0);
  // On the way back down (the button): still following, and the glide is not cut short by following the end.
  const gliding = useRef(false);
  // When the person last acted on the conversation itself. A held pointer (the scrollbar) counts until it lets go.
  const touched = useRef(-Infinity);
  // The row last brought to the top of the view, until the person moves it: the step before or after goes from there.
  const brought = useRef<string | null>(null);
  const touch = () => {
    touched.current = performance.now();
    gliding.current = false;
    brought.current = null;
  };
  const hold = () => {
    touched.current = Infinity;
    gliding.current = false;
    brought.current = null;
    window.addEventListener("pointerup", touch, { once: true });
    window.addEventListener("pointercancel", touch, { once: true });
  };
  const [away, setAway] = useState(false);
  const [following, setFollowing] = useState(true);
  const unreadCount = useUnread(rows, following);
  /** To the end, as the conversation grows while the person is at it: at once, or mid-glide, on to the new end. */
  const stick = (el: HTMLElement) => {
    if (gliding.current) el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
    else el.scrollTop = el.scrollHeight;
  };
  // Reading above the end, the row at the top of the view stays where it is.
  const anchor = useRef<{ key: string; top: number } | null>(null);
  const holdPlace = (el: HTMLElement) => {
    const row = anchor.current && el.querySelector<HTMLElement>(`[data-step-key="${CSS.escape(anchor.current.key)}"]`);
    if (row) el.scrollTop += row.getBoundingClientRect().top - el.getBoundingClientRect().top - anchor.current!.top;
  };
  const firstRow = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    const el = scroll.current;
    const cameAbove = firstRow.current !== undefined && firstRow.current !== rows[0]?.key;
    firstRow.current = rows[0]?.key;
    if (el && atEnd.current) stick(el);
    else if (el && cameAbove) holdPlace(el); // earlier rows, before they are painted (工单 #308)
    if (el) lastTop.current = el.scrollTop;
  }, [rows, bottom, follow]);

  // Earlier rows are asked for a screen and a half before the top is reached; a failed reading waits for the person.
  const askEarlier = () => {
    const el = scroll.current;
    if (el && earlier?.state === "idle" && el.scrollTop < 1.5 * el.clientHeight) earlier.load();
  };
  useEffect(askEarlier, [rows, earlier?.state]); // eslint-disable-line react-hooks/exhaustive-deps

  /** Leaves the end for a row. The list's own way there: it is drawn first, however far, then brought into view (工单 #291 #54). */
  const bring: ConversationView["bring"] = (key, { block = "center", flash = false, then } = {}) => {
    atEnd.current = false;
    gliding.current = false;
    brought.current = block === "start" ? key : null;
    virtual.scrollToKey(key, {
      block,
      smooth: false,
      then: (node) => {
        const el = scroll.current;
        if (el) {
          lastTop.current = el.scrollTop;
          // Within the last screen there is nowhere else to be than at the end.
          atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < AT_END;
        }
        if (flash) {
          node.classList.add("agy-jump-hit");
          setTimeout(() => node.classList.remove("agy-jump-hit"), 1800);
        }
        then?.(node);
      },
    });
  };
  /** The part of the view that nothing is over, top and bottom, on the screen. */
  const clear = () => {
    const el = scroll.current!.getBoundingClientRect();
    return { top: el.top + OVER_TOP, bottom: el.bottom - bottom };
  };
  const view: ConversationView = {
    list,
    under: bottom,
    place: () => {
      const at0 = brought.current === null ? -1 : rows.findIndex((r) => r.key === brought.current);
      if (at0 >= 0) return { row: at0, past: false, end: false };
      if (atEnd.current) return { row: rows.length - 1, past: false, end: true };
      const top = scroll.current?.getBoundingClientRect().top ?? 0;
      const at = [...(list?.querySelectorAll<HTMLElement>("[data-step-key]") ?? [])].find((node) => node.getBoundingClientRect().bottom > top + 16); // past the margin a row brought to the top keeps
      return { row: at ? rows.findIndex((r) => r.key === at.dataset.stepKey) : 0, past: at !== undefined && at.getBoundingClientRect().top < top - 1, end: false };
    },
    bring,
    toEnd: () => toEnd(),
    inSight: (r) => {
      const [at, { top, bottom }] = [r.getBoundingClientRect(), clear()];
      return at.top >= top && at.bottom <= bottom;
    },
    centre: (r) => {
      const [at, { top, bottom }] = [r.getBoundingClientRect(), clear()];
      atEnd.current = false;
      brought.current = null;
      scroll.current!.scrollTop += (at.top + at.bottom) / 2 - (top + bottom) / 2;
      lastTop.current = scroll.current!.scrollTop;
    },
  };

  useEffect(() => {
    if (!jump || !rows.some((r) => r.key === jump.key)) return;
    bring(jump.key, { flash: true });
  }, [jump?.nonce, jump?.key]); // eslint-disable-line react-hooks/exhaustive-deps

  // Before it is painted, and only while the person has not moved it or written to it since.
  useLayoutEffect(() => {
    if (opens !== undefined && touched.current === -Infinity && sent === 0) bring(opens, { block: "start" });
  }, [opens]); // eslint-disable-line react-hooks/exhaustive-deps

  // Fonts, formulas, diagrams and tables can resize without a new event: the place is held then too, and at the end,
  // the end stays in view.
  const rememberAnchor = () => {
    const el = scroll.current;
    if (!el) return;
    // At the end there is nothing to hold, and finding the row measures every one above it, at each scroll that follows.
    if (atEnd.current) {
      anchor.current = null;
      return;
    }
    const top = el.getBoundingClientRect().top;
    const row = [...el.querySelectorAll<HTMLElement>("[data-step-key]")].find((node) => node.getBoundingClientRect().bottom > top);
    anchor.current = row ? { key: row.dataset.stepKey!, top: row.getBoundingClientRect().top - top } : null;
  };
  const empty = unread !== undefined;
  useEffect(() => {
    const el = scroll.current;
    const body = el?.firstElementChild;
    if (!el || !body) return;
    let frame = 0;
    const observer = new ResizeObserver(() => {
      // Following the end needs no frame of its own: this runs before the frame it resized is painted.
      if (atEnd.current) {
        stick(el);
        lastTop.current = el.scrollTop;
        return;
      }
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        if (atEnd.current) return; // sent back to the end meanwhile: holding the old place would stop the way there
        holdPlace(el);
        lastTop.current = el.scrollTop;
        rememberAnchor();
      });
    });
    observer.observe(body);
    // A glide cut short (the conversation grew under it) goes on to where it was meant to end, for as long as it gets
    // anywhere.
    let cutAt = -1;
    const ended = () => {
      if (!gliding.current) {
        cutAt = -1;
        return;
      }
      if (atEnd.current && el.scrollTop > cutAt && el.scrollHeight - el.scrollTop - el.clientHeight >= AT_END) {
        cutAt = el.scrollTop;
        stick(el);
        return;
      }
      cutAt = -1;
      gliding.current = false;
      if (atEnd.current) el.scrollTop = el.scrollHeight;
    };
    el.addEventListener("scrollend", ended);
    return () => {
      observer.disconnect();
      el.removeEventListener("scrollend", ended);
      cancelAnimationFrame(frame);
    };
  }, [empty]);
  const onScroll = () => {
    const el = scroll.current;
    if (!el) return;
    const below = el.scrollHeight - el.scrollTop - el.clientHeight;
    // Only the person going up leaves the end. Rows settle their heights after the scroll that followed them,
    // which moves the position with no one touching anything: that goes back to the end.
    // On the way back down (the button), it is following already: the glide goes on.
    if (below < AT_END) {
      atEnd.current = true;
      gliding.current = false;
    } else if (gliding.current) {
      // Gliding down.
    } else if (el.scrollTop < lastTop.current && performance.now() - touched.current < 1000) atEnd.current = false;
    else if (atEnd.current) el.scrollTop = el.scrollHeight;
    lastTop.current = el.scrollTop;
    setFollowing(atEnd.current);
    setAway(!atEnd.current && el.scrollHeight - el.scrollTop - el.clientHeight > AWAY);
    rememberAnchor();
    askEarlier();
  };
  const toEnd = () => {
    const el = scroll.current;
    if (!el) return;
    atEnd.current = true;
    brought.current = null;
    gliding.current = !motionOff();
    setFollowing(true);
    setAway(false);
    glideToEnd(el);
    lastTop.current = el.scrollTop;
  };

  useEffect(() => {
    if (sent > 0) toEnd();
  }, [sent]); // eslint-disable-line react-hooks/exhaustive-deps

  // Keys scroll it wherever the focus is (a click in it leaves the focus on the page, not on it): they are the
  // person's own going up, not a move to undo by following the end (工单 #291 #53).
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.altKey && (e.ctrlKey || e.metaKey)) return; // the menu's 跳到上一轮, which moves it itself
      if (!SCROLL_KEYS.has(e.key) || (e.target as Element | null)?.closest?.("input, textarea, select, [contenteditable=true], [role=menu], [role=listbox]")) return;
      touch();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // The list itself is not read out as it streams or as rows come back into it scrolling up; a live turn's end is,
  // once (工单 #291 #50).
  const { t } = useTranslation("session");
  const [ended, setEnded] = useState("");
  const wasLive = useRef(live);
  useEffect(() => {
    if (wasLive.current && !live) setEnded(t("chat.turnEnded"));
    else if (live) setEnded("");
    wasLive.current = live;
  }, [live, t]);

  // Leaving a conversation read far back: what it held goes back once the next page settles (memory.ts).
  const held = useRef(0);
  held.current = rows.length;
  useEffect(() => () => void (held.current >= HEAVY_ROWS && releaseAfterLeaving()), []);

  return (
    <>
      {top}
      {!empty && over?.(view)}
      <div className="cscroll markdown-chat" ref={scrollRef} onScroll={onScroll} onWheel={touch} onTouchMove={touch} onKeyDown={touch} onPointerDown={hold}>
        {empty ? unread : <div className="dbody" style={bottom > 0 ? { paddingBottom: bottom + 40 } : undefined}>
          {earlier ? <EarlierRow earlier={earlier} /> : head}
          <div className="tr" role="log" aria-live="off" aria-label={label} ref={setList} data-rows={rows.length}>
            {/* One flat list of keyed rows and spaces: a row keeps its element (and what is selected in it) however the parts change. */}
            {virtual.parts.flatMap((part) =>
              "space" in part
                ? [<div key={`space:${part.at}`} className="vspace" style={{ height: part.space }} aria-hidden="true" />]
                : rows.slice(part.from, part.to).map((r) => (
                    <div key={r.key} className="vrow" data-step-key={r.key} ref={virtual.measure(r.key)}>
                      {row(r)}
                    </div>
                  )),
            )}
          </div>
          {foot}
        </div>}
      </div>
      <span className="sr-only" aria-live="polite" aria-atomic="true">{ended}</span>
      {!mergeJump && <ToBottomButton on={away} unread={unreadCount} live={live} onClick={toEnd} style={{ "--dock": `${bottom}px` } as CSSProperties} />}
      {control?.(setCtlHeight, dock ? dockHeight : 0, { away, unread: unreadCount, toEnd })}
      {dock?.(setDockHeight)}
    </>
  );
}

/** Over the first row shown while there are earlier ones: they are coming, or could not be read (工单 #308). As high either way. */
function EarlierRow({ earlier }: { earlier: Earlier }) {
  const { t } = useTranslation("session");
  const failed = earlier.state === "failed";
  return (
    <div className="earlier" role="status" data-testid="earlier" data-state={earlier.state}>
      {failed ? <Icon name="warn" className="sm" /> : <span className="busy" aria-hidden="true"><i /></span>}
      <span>{t(failed ? "chat.earlier.failed" : "chat.earlier.loading")}</span>
      {failed && (
        <button type="button" className="btn sm" onClick={earlier.load}>
          {t("chat.retry")}
        </button>
      )}
    </div>
  );
}

/** Under a conversation whose last turn went well: a quiet line that says so. */
export function DoneLine({ text }: { text: string }) {
  return (
    <div className="livebar" style={{ justifyContent: "center", paddingTop: 18 }}>
      <Icon name="check" className="sm" />
      <span>{text}</span>
    </div>
  );
}

/** What the find bar may cover of the conversation's top (find.css). */
const OVER_TOP = 56;

/** The keys that scroll a conversation, read as the person's own move (工单 #291 #53). */
const SCROLL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);

/** How long a conversation may take to come before the page says it can't be read. */
const unreadWait = 15_000;

type Unreadable = { kind: "notConnected" } | { kind: "offline"; machine: Machine } | { kind: "noAnswer" };

/**
 * Why a conversation can't be read now: it is kept on the machine the
 * session runs on, and this Mac isn't connected, or that machine is
 * offline, or (a while after the page opened, still behind) it doesn't
 * answer. The stream keeps trying meanwhile.
 */
function useUnreadable(s: Session, behind: boolean): Unreadable | undefined {
  const st = useStore();
  const [late, setLate] = useState(false);
  useEffect(() => {
    const id = setTimeout(() => setLate(true), unreadWait);
    return () => clearTimeout(id);
  }, []);
  const m = st.machines.find((x) => x.machineId === s.machineId);
  if (m?.local) return undefined;
  if (st.status?.relayConnected === false) return { kind: "notConnected" };
  if (m && !m.online) return { kind: "offline", machine: m };
  return behind && late ? { kind: "noAnswer" } : undefined;
}

/** Why a conversation's events could not be read, and a way to try again now (工单 #291 #21). */
function ReadFailed({ failed, line = false }: { failed: ReadFailure; line?: boolean }) {
  const { t } = useTranslation("session");
  const retry = (
    <button className="btn sm" disabled={failed.retrying} onClick={failed.retry} data-testid="events-retry">
      {failed.retrying ? t("chat.unread.retrying") : t("chat.retry")}
    </button>
  );
  if (line)
    return (
      <div className="livebar stale" role="alert" style={{ justifyContent: "center", paddingTop: 18 }}>
        <Icon name="warn" className="sm" />
        <span title={errorText(failed.error)}>{t("chat.unread.failed")}</span>
        {retry}
      </div>
    );
  return (
    <div className="empty" role="alert" data-testid="events-failed">
      <Mark size={40} variant="wait" />
      <b>{t("chat.unread.failed")}</b>
      <span className="sel-text">{errorText(failed.error)}</span>
      {retry}
    </div>
  );
}

/** In place of a conversation not read yet: why, or the wait. */
function Unread({ s, failed }: { s: Session; failed?: ReadFailure }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const why = useUnreadable(s, true);
  const now = useNow(30_000);
  const name = machineName(st, s.machineId);
  // Reading broke on a machine that is there (this one's own, say): said so, not a wait without end (工单 #291 #21).
  if (!why && failed) return <ReadFailed failed={failed} />;
  // The wait in words too, not the animation alone (工单 #291 #50).
  if (!why)
    return (
      <div className="empty" aria-live="polite">
        <Mark size={40} variant="pulse" />
        <span>{t("chat.unread.loading")}</span>
      </div>
    );
  let title: string, detail: string;
  if (why.kind === "notConnected") {
    title = t("chat.unread.notConnected");
    detail = t("chat.unread.notConnectedDetail", { name });
  } else if (why.kind === "offline") {
    const seen = dateOf(why.machine.lastSeen);
    title = t("chat.unread.offline", { name });
    detail = seen ? t("chat.unread.offlineSeen", { ago: agoText(seen, now) }) : t("chat.unread.offlineDetail");
  } else {
    title = t("chat.unread.noAnswer", { name });
    detail = t("chat.unread.noAnswerDetail");
  }
  return (
    <div className="empty" role="status">
      <Mark size={40} variant="wait" />
      <b>{title}</b>
      <span>{detail}</span>
    </div>
  );
}

/** Under a conversation kept from before that can't be brought up to date now: a quiet line that says why it may be old. */
function Stale({ s, behind, failed }: { s: Session; behind: boolean; failed?: ReadFailure }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const why = useUnreadable(s, behind);
  if (!why && failed && behind) return <ReadFailed failed={failed} line />; // 工单 #291 #21
  if (!why) return null;
  return (
    <div className="livebar stale" role="status" style={{ justifyContent: "center", paddingTop: 18 }}>
      <Icon name="wifi" className="sm" />
      <span>{t(`chat.stale.${why.kind}`, { name: machineName(st, s.machineId) })}</span>
      {s.status === SessionStatus.UNSPECIFIED && <StaleState s={s} />}
    </div>
  );
}

/** What was last known of the session, and since when its machine has been out of touch (docs/session-states.md). */
function StaleState({ s }: { s: Session }) {
  const v = useStateView(s);
  return <b className="stale-state">{stateLine(v)}</b>;
}

/** When the turn before the one starting at items[i] started (for its time line). */
function previousTurn(items: Step[], i: number): Date | undefined {
  if (items[i].kind !== "turn") return undefined;
  for (let j = i - 1; j >= 0; j--) {
    const it = items[j];
    if (it.kind === "turn") return it.at;
  }
  return undefined;
}

/**
 * A row of the list: its item, whether it ends a turn's reply (and then that turn's words), whether it is the reply
 * being written, and the turn before it.
 */
type ChatRow = VirtualRow & { it: Step; end: boolean; turn?: TurnText; live: boolean; previous: Date | undefined; past?: boolean };

/** Each kind's height until rows of it are measured: only how long the scrollbar is depends on it. */
const rowHeights: Record<string, number> = { agentControl: 30, compacted: 30, dshRuns: 30, turn: 30, user: 64, agent: 220, tools: 32, question: 80, turnEnd: 36, message: 100, error: 36, rollback: 36, rescued: 76, cacheWarmup: 28, backgroundStopped: 56 };

/**
 * The rows the conversation draws, in order: the items but those that draw nothing (a time line within half an hour of
 * the turn before, a question still pending, a turn that went well, the session's current failure, told at the end).
 * partial: earlier items are not read yet (工单 #308); the first turn's time line waits for the turn before it, and the
 * words of a reply whose start is among them are not given as the whole of it. past: a later turn went on after it.
 */
function rowsOf(items: Step[], turns: Map<bigint, TurnText>, current: Failure | undefined, partial: boolean): ChatRow[] {
  const out: ChatRow[] = [];
  let begun = !partial; // a turn's start came by
  const last = items.findLastIndex((it) => it.kind === "turn");
  items.forEach((it, i) => {
    const previous = previousTurn(items, i);
    const first = it.kind === "turn" && !begun;
    if (it.kind === "turn") begun = true;
    if ((first && !it.woken) || !draws(it, previous, current)) return;
    const turn = turns.get(it.seq);
    out.push({ key: String(it.seq), kind: it.kind, it, end: turn !== undefined, turn: begun ? turn : undefined, live: false, previous, past: i < last });
  });
  return out;
}

/**
 * The row of the reply the agent is still writing: keyed as its stored message will be, the event after the last. Its
 * words are not in it: its row reads them as they grow (AgentRowText, 工单 #291 #26).
 */
function draftRow(seq: bigint): ChatRow {
  return { key: String(seq), kind: "agent", it: { kind: "agent", seq, text: "", at: undefined }, end: false, live: true, previous: undefined };
}

/** The reply being written, for what shows it: its row, the checklist over the conversation, the composer's rate (工单 #291 #26). */
const LiveDraftContext = createContext<LiveDraft>({ get: () => "", subscribe: () => () => {} });

const noDraft: LiveDraft = { get: () => "", subscribe: () => () => {} };

/**
 * A reply's row. While it is being written it reads its words as they grow (only this row is drawn again, not the
 * page); when the stored message takes its place it is the same component, so its code blocks, tables and diagrams
 * stay as drawn (工单 #291 #26).
 */
function AgentRowText(props: Parameters<typeof AgentText>[0]) {
  const live = useContext(LiveDraftContext);
  const draft = useLiveDraft(props.live ? live : noDraft);
  return <AgentText {...props} text={props.live ? draft : props.text} />;
}

/** The checklist over the conversation: the stored events', or a newer one the reply being written holds (#209). */
function ChecklistTop({ stored, drafting }: { stored: StageChecklist | undefined; drafting: boolean }) {
  const text = useLiveDraft(useContext(LiveDraftContext));
  const draft = drafting ? text : "";
  // Only the reply's own words are read again as it grows, not every event (extractSessionChecklist: a draft's list wins).
  const fromDraft = useMemo(() => (draft.trim() === "" ? undefined : extractSessionChecklist([], draft)), [draft]);
  const checklist = fromDraft ?? stored;
  return checklist ? <StageChecklistBar checklist={checklist} /> : null;
}

/** Whether an item draws anything (RowView returns null for those that don't). */
function draws(it: Step, previous: Date | undefined, current: Failure | undefined): boolean {
  switch (it.kind) {
    case "turn":
      return !!it.woken || (!!it.at && turnTimeLine(it.at, previous, new Date()) !== null);
    case "question":
      return !!it.resolution;
    case "turnEnd":
      return it.end.isError ? isInterruption(it.end.failure) || !sameFailure(current, it.end.failure) : footed(it);
    case "error":
      return isInterruption(it.error.failure) || !sameFailure(current, it.error.failure);
    default:
      return true;
  }
}

/**
 * starter: who started the session ("owner" or a client id). rollback: rolls back to before this turn's prompt, once
 * confirmed. fork: forks a new session from before it. editResend: edits this prompt in place and branches from here.
 */
type RowProps = {
  it: Step; rowKey: string; end: boolean; turn?: TurnText; live: boolean; sessionId: string; clients: Client[]; grant: string; starter: string; previous: Date | undefined; rollback?: () => void; fork?: () => void; editResend?: (edited: string) => Promise<void>;
};

/**
 * A row renders again only when what it shows changed: the conversation's
 * items are made anew from the events each time, but an event never changes
 * (the reply being written only grows).
 */
const Row = memo(
  RowView,
  (a, b) =>
    sameStep(a.it, b.it) && a.rowKey === b.rowKey && a.end === b.end && a.turn?.prompt === b.turn?.prompt && a.turn?.reply === b.turn?.reply &&
    a.live === b.live && a.sessionId === b.sessionId &&
    a.clients === b.clients && a.grant === b.grant && a.starter === b.starter && a.previous?.getTime() === b.previous?.getTime() &&
    !a.rollback === !b.rollback && !a.fork === !b.fork && !a.editResend === !b.editResend,
);

function sameStep(a: Step, b: Step): boolean {
  if (a.kind !== b.kind || a.seq !== b.seq) return false;
  switch (a.kind) {
    case "turn":
      return a.at?.getTime() === (b as typeof a).at?.getTime();
    case "agent":
      return a.text === (b as typeof a).text;
    case "tools": {
      const c = (b as typeof a).calls;
      return a.calls.length === c.length && a.calls.every((x, i) => x.call === c[i].call && x.result === c[i].result && x.running === c[i].running && x.unknown === c[i].unknown);
    }
    case "question":
      return a.resolution === (b as typeof a).resolution;
    default:
      return true;
  }
}

/**
 * Who wrote a message, when it is said: the one who started the session speaks on the right with no name (the card
 * says who); anyone else who wrote into it (you, in a session one of your agents started; another agent) is named: by
 * the name its connection has now, not the one kept with the message (工单 #101: "Muse (<its address>)" from before #85).
 */
function writtenBy(from: string, fromName: string, starter: string, clients: Client[], you: string): string | undefined {
  if (from === "" || from === starter) return undefined;
  return from === "owner" ? you : agentName(clients.find((c) => c.clientId === from)?.label || fromName || from);
}

/** Whether a turn that went well says what it came to (#325): it changed files, or went on for a minute or more. */
function footed(it: Extract<Step, { kind: "turnEnd" }>): boolean {
  return (it.end.diffStat?.filesChanged ?? 0) > 0 || (it.took ?? 0) >= 60_000;
}

/** What a turn came to, in one quiet line: how long it went, and the files it changed, which a click shows. */
function TurnFoot({ end, took }: { end: TurnCompleted; took: number | undefined }) {
  const { t } = useTranslation("session");
  const open = useContext(OpenInChanges);
  const d = end.diffStat;
  const words = took !== undefined && <span>{t("foot.took", { time: tookText(t, took) })}</span>;
  if (!d?.filesChanged) return <div className="tfoot">{words}</div>;
  return (
    <button type="button" className="tfoot" disabled={!open} title={t("foot.open")} onClick={() => open?.("", end.turn)}>
      {words}
      {words && <i aria-hidden="true">·</i>}
      <span>{t("foot.files", { count: d.filesChanged })}</span>
      {d.insertions > 0 && <b className="ins">+{d.insertions}</b>}
      {d.deletions > 0 && <b className="del">−{d.deletions}</b>}
      <Icon name="chevR" className="sm" />
    </button>
  );
}

function RowView({ it, rowKey, end, turn, live, sessionId, clients, grant, starter, previous, rollback, fork, editResend }: RowProps) {
  const { t } = useTranslation("session");
  switch (it.kind) {
    case "turn":
      if (it.woken) return <><TimeLine at={it.at} previous={previous} /><WokenLine turn={it.turn} by={it.wokenBy ?? ""} /></>;
      return <TimeLine at={it.at} previous={previous} />;
    case "user": {
      const by = writtenBy(it.from, it.fromName, starter, clients, t("chat.fromYou"));
      return <UserBubble text={it.text} at={it.at} by={by} seq={it.seq} rollback={rollback} fork={fork} editResend={editResend} files={it.attachments} forwarded={it.forwarded} route={it.route} />;
    }
    case "agent":
      // A turn's reply is one, however many times it writes: when it is over, its last words say when and Copy.
      return <AgentRowText text={it.text} end={end} turn={turn} at={it.at} live={live} seq={it.seq} />;
    case "tools":
      return it.calls.length === 1 ? (
        <ToolRow id={String(it.calls[0].seq)} call={it.calls[0].call} result={it.calls[0].result} resultSeq={it.calls[0].resultSeq} running={it.calls[0].running} unknown={it.calls[0].unknown} sessionId={sessionId} />
      ) : (
        <ToolGroup id={rowKey} calls={it.calls} sessionId={sessionId} />
      );
    case "question":
      // The pending question is in the control area; a settled one stays in the conversation.
      if (!it.resolution) return null;
      return (
        <div className="tq">
          <Icon name="q" className="sm" /><b>{t("chat.agentAsked")}</b>
          <span className="sel-text">{it.question.items.map((x) => x.text).join(" ")}</span>
          <div className="ans">{resolutionTitle(it.resolution, (by) => { const l = clients.find((c) => c.clientId === by)?.label; return l ? agentName(l) : by; })}</div>
        </div>
      );
    case "turnEnd": {
      const end = it.end;
      if (end.isError && isInterruption(end.failure)) return <InterruptNote failure={end.failure} clients={clients} grant={grant} />;
      // The session's current failure is told once, at the end (rowsOf leaves it out); an earlier one (a later turn went on) in one quiet line.
      if (end.isError) return <FailLine id={rowKey} sessionId={sessionId} turn={end.turn} failure={end.failure} message={end.failure?.message ?? ""} />;
      return footed(it) ? <TurnFoot end={end} took={it.took} /> : null;
    }
    case "rollback":
      return <div className="tnote">{t("chat.rolledBackNote", { turn: it.turn, from: it.turn + 1, to: it.lastTurn })}</div>;
    case "agentControl":
      return <AgentControlNote action={it.action} name={agentName(clients.find((c) => c.clientId === it.by)?.label || it.byName || it.by)} at={it.at} />;
    case "compacted":
      return <CompactedNote at={it.at} />;
    case "dshRuns":
      return <div className="tnote" role="note" data-testid="dsh-runs">{t(it.inDesktop ? "chat.dshInDesktop" : "chat.dshByItself")}</div>;
    case "rescued":
      return <RescuedBanner rescued={it.rescued} />;
    case "cacheWarmup":
      return <CacheWarmupRow warmup={it.warmup} />;
    case "backgroundStopped":
      return (
        <div className="bgstop" role="note">
          <b>{backgroundStoppedTitle()}</b>
          <span>{backgroundStoppedLine(it.tasks, it.reason)}</span>
        </div>
      );
    case "message":
      // A message between the session and another of the owner's agents: who, and what became of it.
      return (
        <div className={it.direction === "in" ? "msg in" : "msg out"}>
          <div className="msg-head">
            <Icon name="mail" className="sm" />
            <b>{t(it.direction === "in" ? "chat.messageFrom" : "chat.messageTo", { name: it.name || it.address })}</b>
            {it.delivered === "queued" && <span className="msg-note">{t("chat.messageQueued")}</span>}
          </div>
          <div className="msg-body sel-text"><Markdown text={it.text} /></div>
          {!!it.attachments?.length && <SentFiles files={it.attachments} />}
        </div>
      );
    case "workspaceRequest": {
      // A managed workspace's request, as it stands after this change: shown only (the coordinator answers it through Aide's messages).
      const r = it.request;
      const by = r.from === "agent" ? t("chat.workspaceByAgent") : r.fromName || r.from;
      return (
        <div className="msg in">
          <div className="msg-head">
            <Icon name="mail" className="sm" />
            <b>{t("chat.workspaceRequest", { kind: t(`chat.workspaceKind.${r.kind}`, { defaultValue: r.kind }), item: r.item })}</b>
            <span className="msg-note">{t(`chat.workspaceStatus.${r.status}`, { defaultValue: r.status })} · {by}</span>
          </div>
          {r.note !== "" && <div className="msg-body sel-text"><Markdown text={r.note} /></div>}
        </div>
      );
    }
    case "error": {
      const e = it.error;
      // Stopped before its turn began (queued or starting): an interruption, not a failure.
      if (isInterruption(e.failure)) return <InterruptNote failure={e.failure} clients={clients} grant={grant} />;
      return <FailLine id={rowKey} sessionId={sessionId} failure={e.failure} message={e.message} />;
    }
  }
}

/** Pinned stage checklist progress bar parsed from agent markdown checklists (#209). */
export function StageChecklistBar({ checklist }: { checklist: StageChecklist }) {
  const { t } = useTranslation("session");
  const done = checklist.completed === checklist.total && checklist.total > 0;
  const [expanded, setExpanded] = useState(false);
  const prevDone = useRef(done);
  useEffect(() => {
    if (done && !prevDone.current) setExpanded(false);
    prevDone.current = done;
  }, [done]);

  const activeItem = checklist.items.find((x) => x.status === "running") ?? checklist.items.find((x) => x.status === "pending");

  return (
    <div
      className={`stage-checklist ${done ? "done" : ""} ${expanded ? "open" : ""}`}
      data-testid="stage-checklist"
      role="region"
      aria-label={t("chat.checklistLabel")}
    >
      <button
        type="button"
        className="stage-checklist-bar"
        aria-expanded={expanded}
        title={t(expanded ? "chat.checklistCollapse" : "chat.checklistExpand")}
        onClick={() => setExpanded((v) => !v)}
      >
        <Icon name={done ? "check" : "checklist"} className={`sm ${done ? "ok-ic" : ""}`} />
        <b className="stage-checklist-cnt">{t("chat.checklistProgress", { completed: checklist.completed, total: checklist.total })}</b>
        <span className="stage-checklist-track" aria-hidden="true">
          <i style={{ width: `${checklist.percent}%` }} />
        </span>
        <span className="stage-checklist-cur">
          {done ? t("chat.checklistDone", { total: checklist.total }) : activeItem?.title ?? t("chat.checklistLabel")}
        </span>
        <Icon name="caret" className={`sm chev ${expanded ? "open" : ""}`} />
      </button>
      {expanded && (
        <ul className="stage-checklist-items">
          {checklist.items.map((item, idx) => (
            <li key={`${idx}:${item.title}`} className={`st-${item.status}`}>
              {item.status === "complete" ? (
                <Icon name="check" className="sm ok-ic" />
              ) : item.status === "running" ? (
                <span className="mini-spin" aria-hidden="true" />
              ) : item.status === "failed" ? (
                <Icon name="alert" className="sm" />
              ) : (
                <i className="stage-dot" aria-hidden="true" />
              )}
              <span>{item.title}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

const RESCUE_ITEM_KEYS = {
  "session event timeline": "chat.rescueItem.timeline",
  "session event timeline was empty": "chat.rescueItem.timelineEmpty",
  "unstreamed mid-turn model thoughts/output from interrupted turn": "chat.rescueItem.unstreamed",
  "provider conversation reference unavailable; local archive not linked": "chat.rescueItem.noRef",
  "local Antigravity conversation archive": "chat.rescueItem.archive",
  "local Antigravity conversation archive not found on disk": "chat.rescueItem.archiveMissing",
  "brain artifacts": "chat.rescueItem.brain",
  "no brain artifacts (task.md / implementation_plan.md) on disk": "chat.rescueItem.brainMissing",
  "workspace git status": "chat.rescueItem.git",
} as const;

/** Rescued session provenance banner (#211): recovered turns, workspace files, recovered items and unrecovered gaps. */
function RescuedBanner({ rescued }: { rescued: SessionRescued }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const trItem = (raw: string) =>
    Object.prototype.hasOwnProperty.call(RESCUE_ITEM_KEYS, raw)
      ? t(RESCUE_ITEM_KEYS[raw as keyof typeof RESCUE_ITEM_KEYS])
      : raw;
  const fromTitle =
    rescued.fromTitle ||
    st.sessions.find((x) => x.sessionId === rescued.fromSessionId)?.title ||
    rescued.fromSessionId.slice(0, 8);
  return (
    <div className="rescued-card" data-testid="session-rescued-banner" role="status">
      <div className="rescued-head">
        <Icon name="check" className="sm ok-ic" />
        <b>{t("chat.rescuedTitle", { title: fromTitle, turns: rescued.recoveredTurns })}</b>
        {rescued.fromSessionId !== "" && (
          <button type="button" className="link" onClick={() => st.select(rescued.fromSessionId)}>
            {t("chat.openOriginal")}
          </button>
        )}
      </div>
      {rescued.modifiedFiles.length > 0 && (
        <div className="rescued-line mono">{t("chat.rescuedFiles", { files: rescued.modifiedFiles.join(", ") })}</div>
      )}
      {rescued.recoveredItems.length > 0 && (
        <div className="rescued-line">{t("chat.rescuedRecovered", { items: rescued.recoveredItems.map(trItem).join(" · ") })}</div>
      )}
      {rescued.missingItems.length > 0 && (
        <div className="rescued-line warn">{t("chat.rescuedMissing", { items: rescued.missingItems.map(trItem).join(" · ") })}</div>
      )}
    </div>
  );
}

/** Compact prompt cache keepalive / manual warmup trace (#214). */
function CacheWarmupRow({ warmup }: { warmup: CacheWarmupEvent }) {
  const { t } = useTranslation("session");
  if (warmup.error !== "") {
    return (
      <div className="tnote warmup-note warn" data-testid="cache-warmup-row">
        {t("chat.warmupFailed", { error: warmup.error })}
      </div>
    );
  }
  const inTok = Number((warmup.usage?.inputTokens ?? 0n) + (warmup.usage?.cacheReadTokens ?? 0n));
  const outTok = Number(warmup.usage?.outputTokens ?? 0n);
  const tokens = `${formatCompactTokens(inTok)} in / ${formatCompactTokens(outTok)} out`;
  const key = warmup.hit ? (warmup.auto ? "chat.warmupAutoHit" : "chat.warmupManualHit") : "chat.warmupDone";
  return (
    <div className="tnote warmup-note" data-testid="cache-warmup-row">
      <Icon name="bolt" className="sm" />
      <span>{t(key, { tokens })}</span>
    </div>
  );
}

/**
 * What was sent to the agent, on the right; no name (the info card says who). On hover, its actions (when it was sent,
 * Copy, Fork, Inline Edit #206, rolling back): the user-actions slot, as dsh-rewind seats its rewind (工单 #248).
 * by: who wrote it, when that isn't who the conversation belongs to. seq: its stored event's, its durable id, which
 * its actions address it by; none for a message not stored yet. route: how it reached the agent, when it was sent
 * while a turn ran (工单 #302).
 */
export function UserBubble({
  text,
  at,
  by,
  seq,
  rollback,
  fork,
  editResend,
  files = [],
  forwarded,
  route,
}: {
  text: string;
  at?: Date;
  by?: string;
  seq?: bigint;
  rollback?: () => void;
  fork?: () => void;
  editResend?: (edited: string) => Promise<void>;
  files?: AttachmentInfo[];
  forwarded?: ForwardedInfo;
  route?: MessageRoute;
}) {
  const { t } = useTranslation("session");
  const [editing, setEditing] = useState(false);
  const [draftText, setDraftText] = useState(text);
  const [busy, setBusy] = useState(false);
  // Past six lines as drawn, folded until opened (工单 #292 条目 3); opened, it stays open while scrolled away.
  const bub = useRef<HTMLDivElement>(null);
  const [long, setLong] = useState(false);
  const [unfolded, setUnfolded] = useRowState(seq === undefined ? undefined : `unfold:${seq}`, false);
  useLayoutEffect(() => {
    const el = bub.current;
    if (!el) return;
    const measure = () => {
      const cs = getComputedStyle(el);
      setLong(folds(drawnLines(el.scrollHeight, parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom), parseFloat(cs.lineHeight))));
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [text, editing]);

  const submitEdit = async () => {
    if (!editResend || busy || draftText.trim() === "") return;
    setBusy(true);
    try {
      await editResend(draftText);
      setEditing(false);
    } catch {
      // Toast already surfaced; preserve edited draft in place.
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className={`um ${editing ? "editing" : ""}`} data-message-seq={seq === undefined ? undefined : String(seq)}>
      {by && <div className="um-by">{by}</div>}
      <WayLabel route={route} />
      {forwarded && (forwarded.sourceSessionTitle || forwarded.sourceMachineName || forwarded.sourceSessionId) && (
        <div className="um-fwd" data-testid="forwarded-attribution">
          <Icon name="reply" className="sm" />
          <span>
            {t("chat.forwardedFrom", {
              machine: forwarded.sourceMachineName || forwarded.sourceMachineId,
              session: forwarded.sourceSessionTitle || forwarded.sourceSessionId.slice(0, 8),
            })}
            {forwarded.expectReply ? ` · ${t("chat.expectReply")}` : ""}
          </span>
        </div>
      )}
      {files.length > 0 && <SentFiles files={files} />}
      {editing ? (
        <div className="um-edit">
          <textarea
            className="field um-edit-in"
            data-testid="inline-edit-input"
            value={draftText}
            rows={Math.min(8, Math.max(2, draftText.split("\n").length))}
            disabled={busy}
            autoFocus
            onChange={(e) => setDraftText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape" && !busy) {
                e.preventDefault();
                setEditing(false);
              } else if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !busy && draftText.trim() !== "") {
                e.preventDefault();
                void submitEdit();
              }
            }}
          />
          <div className="um-edit-acts">
            <button type="button" className="btn sm" disabled={busy} onClick={() => setEditing(false)}>
              {t("actions.inlineEditCancel")}
            </button>
            <button
              type="button"
              className="btn sm primary"
              data-testid="inline-edit-submit"
              disabled={busy || draftText.trim() === ""}
              onClick={() => void submitEdit()}
            >
              {t(busy ? "actions.forking" : "actions.inlineEditSubmit")}
            </button>
          </div>
        </div>
      ) : (
        <>
          {text !== "" && <div ref={bub} className={long && !unfolded ? "bub sel-text folded" : "bub sel-text"}>{text}</div>}
          {long && (
            <button type="button" className="um-fold" aria-expanded={unfolded} onClick={() => setUnfolded((was) => !was)}>
              {t(unfolded ? "chat.foldLess" : "chat.foldMore")}
            </button>
          )}
          <Copy
            slot="user"
            text={text}
            at={at}
            rollback={rollback}
            fork={fork}
            onEdit={editResend ? () => (setDraftText(text), setEditing(true)) : undefined}
          />
        </>
      )}
    </div>
  );
}

/** The files that went with a message (工单 #143): a picture as its thumbnail (from the machine when sent from elsewhere, 工单 #156), any other by name. */
function SentFiles({ files }: { files: AttachmentInfo[] }) {
  const { t } = useTranslation("common");
  return (
    <ul className="um-files" aria-label={t("composer.sentFiles")}>
      {files.map((f) => (
        <SentFile key={f.sha256 + f.name} f={f} />
      ))}
    </ul>
  );
}

function SentFile({ f }: { f: AttachmentInfo }) {
  const { t } = useTranslation("common");
  const ts = useTranslation("session").t;
  const sessionId = useContentSession();
  const kind = attachmentKind({ name: f.name, type: f.mediaType });
  const got = usePicture(sessionId, f.sha256, "", kind !== "image");
  const pic = typeof got === "object" ? got : undefined;
  const [open, setOpen] = useState(false);
  return (
    <li className={`um-file ${pic ? "img" : ""}`} title={`${f.name}\n${t(`composer.attach.${kind}`)} · ${sizeText(Number(f.size))}`}>
      {pic ? (
        <>
          <button type="button" className="um-file-open" onClick={() => setOpen(true)}>
            {/* Small from its smaller copy where it has one, decoded off the main thread, when near the view (工单 #291 #29). */}
            <img src={pic.thumb ?? pic.url} alt={f.name} decoding="async" loading="lazy" />
          </button>
          {open && <Lightbox pic={{ ...pic, name: f.name }} onClose={() => setOpen(false)} />}
        </>
      ) : (
        <>
          <Icon name={kind === "image" ? "image" : kind === "audio" ? "audio" : "doc"} />
          <span className="um-file-t">
            <b>{f.name}</b>
            <span>{t(`composer.attach.${kind}`)} · {sizeText(Number(f.size))}</span>
          </span>
          {/* Could not be read now, not gone: asked again on a click (工单 #291 #22). */}
          {got === "unreadable" && (
            <button type="button" className="tb" title={ts("picture.unreadable")} aria-label={ts("picture.retry")} onClick={retryPictures}>
              <Icon name="retry" className="sm" />
            </button>
          )}
        </>
      )}
    </li>
  );
}

/**
 * The agent's words across the page. end: the last of its reply, which says when on hover, and Copy. live: still being
 * written. seq: its event's, by which the pictures its turn kept are found (工单 #158). turn: when it ends a finished
 * turn, that turn's words (工单 #248): what the reply handed over, as tags under it; Copy copies the whole reply, and
 * Copy Turn the question with it.
 */
export function AgentText({ text, end, turn, at, live = false, seq }: { text: string; end: boolean; turn?: TurnText; at?: Date; live?: boolean; seq?: bigint }) {
  const { t } = useTranslation("session");
  const pictures = useContext(PicturesContext);
  const reply = useMemo(() => ({ kept: seq === undefined ? undefined : pictures.get(seq), first: new Map<string, number>() }), [pictures, seq]);
  const handed = useMemo(() => (turn && !live ? replyDeliverables(turn.reply) : []), [turn?.reply, live]);
  return (
    <div className={end ? "am end" : "am"}>
      {!live && text.length >= 600 && <TopCopy text={text} />}
      <ReplyContext.Provider value={reply}>
        <Markdown text={text} streaming={live} />
      </ReplyContext.Provider>
      {handed.length > 0 && <Deliverables items={handed} />}
      {end && <Copy text={turn?.reply || text} at={at} whole={turn && turnCopyText(turn, t("chat.asked"), t("chat.replied"))} />}
    </div>
  );
}

const fileIcon = { page: "web", doc: "doc", pdf: "doc", office: "doc", media: "audio", package: "archive" } as const;

/**
 * What a turn's reply handed over (工单 #248, after hermesh #144), as tags under it rather than only in its words: a web
 * page opens in the browser; a file opens the session's changes at it (or, where there are none to open, copies its path).
 */
function Deliverables({ items }: { items: Deliverable[] }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const openInChanges = useContext(OpenInChanges);
  const open = (d: Deliverable) => {
    if (d.kind === "link") window.aide?.openExternal(d.target);
    else if (openInChanges) openInChanges(d.target);
    else void copyText(d.target).then(() => st.show(t("chat.pathCopied")));
  };
  return (
    <ul className="am-dlv" aria-label={t("chat.deliverables")}>
      {items.map((d) => (
        <li key={d.target}>
          <button
            type="button"
            className="am-dlv-i"
            title={d.kind === "link" ? d.target : t(openInChanges ? "chat.deliverableOpen" : "chat.deliverableCopy", { path: d.target })}
            onClick={() => open(d)}
          >
            <Icon name={d.kind === "link" ? "link" : fileIcon[deliverableFile(d.target) ?? "doc"]} className="sm" />
            <span className={`am-dlv-t ${d.kind === "file" ? "mono" : ""}`}>{d.label}</span>
            <Icon name={d.kind === "link" ? "ext" : "chevR"} className="sm am-dlv-go" />
          </button>
          {/* A page can be seen rendered too (工单 #295). */}
          {d.kind === "file" && deliverableFile(d.target) === "page" && <PagePreviewButton path={d.target} name={d.label} />}
        </li>
      ))}
    </ul>
  );
}

function TopCopy({ text }: { text: string }) {
  const { t } = useTranslation("session");
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      className={`am-top-copy ${done ? "done" : ""}`}
      aria-label={t("chat.copy")}
      title={t("chat.copy")}
      onClick={() => navigator.clipboard.writeText(text).then(() => (setDone(true), setTimeout(() => setDone(false), 1500)))}
    >
      <Icon name={done ? "check" : "copy"} className={`sm ${done ? "tick-in ok-ic" : ""}`} />
      <span>{t(done ? "chat.copied" : "chat.copy")}</span>
    </button>
  );
}

/** A turn stopped on purpose: by you, by one of your agents, or by Aide. grant: who can go on with it; "" once a later turn did. */
function InterruptNote({ failure, clients, grant }: { failure: Failure | undefined; clients: Client[]; grant: string }) {
  const { t } = useTranslation("session");
  const by = interrupter(failure);
  const label = clients.find((c) => c.clientId === by)?.label;
  const what = by === "owner" ? t("chat.interruptedByYou") : label ? t("chat.interruptedBy", { name: agentName(label) }) : t("chat.interrupted");
  return <div className="tnote">{grant ? t("chat.interruptedOpen", { what, grant }) : what}</div>;
}

/** One of your agents stopped or archived this session for you (工单 #284): who, and when, so it never just goes quiet. */
function AgentControlNote({ action, name, at }: { action: "interrupt" | "archive"; name: string; at: Date | undefined }) {
  const { t } = useTranslation("session");
  const now = useNow(60_000);
  return (
    <div className="tnote" role="note" data-testid="agent-control" title={at ? at.toLocaleString() : undefined}>
      {t(action === "archive" ? "chat.agentArchived" : "chat.agentStopped", { name })}
      {at && <span className="tnote-at"> · {agoText(at, now)}</span>}
    </div>
  );
}

/** Where the agent compacted its context (工单 #292): the conversation before it is a summary to the agent now. */
export function CompactedNote({ at }: { at: Date | undefined }) {
  const { t } = useTranslation("session");
  return (
    <div className="tnote" role="note" data-testid="compacted" title={at ? at.toLocaleString() : undefined}>
      {t("chat.compacted")}
    </div>
  );
}

/** A time line before a turn, for the first one and after a pause. */
export function TimeLine({ at, previous }: { at: Date | undefined; previous: Date | undefined }) {
  const now = useNow(60_000);
  const text = at ? turnTimeLine(at, previous, now) : null;
  return text ? <div className="tdiv">{text}</div> : null;
}

/** A turn the session began by itself as work its agent left in the background ended (工单 #276), and what ended. */
function WokenLine({ turn, by }: { turn: number; by: string }) {
  return (
    <div className="wdiv">
      <div className="wdiv-l">
        <span><Icon name="woken" />{wokenTitle(turn, by)}</span>
      </div>
      {by !== "" && <div className="wdiv-by sel-text">{by}</div>}
    </div>
  );
}

/**
 * Under a message on hover: when it was sent, Copy, and for a turn's prompt, rolling back, forking, or editing in place;
 * for a turn's last words, Copy Turn (whole: the question and the reply as one text, 工单 #248). slot "user": a sent
 * message's actions, the one seat its rewind and the rest share (工单 #248, after dsh-rewind's user-actions slot).
 */
function Copy({ slot, text, at, rollback, fork, onEdit, whole }: { slot?: "user"; text: string; at?: Date; rollback?: () => void; fork?: () => void; onEdit?: () => void; whole?: string }) {
  const { t } = useTranslation("session");
  const [done, setDone] = useState(false);
  const [wholeDone, setWholeDone] = useState(false);
  return (
    <div className="msg-act" data-slot={slot === "user" ? "user-actions" : undefined}>
      {at && <SentAt at={at} />}
      {onEdit && (
        <button className="tb" data-testid="inline-edit" aria-label={t("actions.inlineEdit")} title={t("actions.inlineEdit")} onClick={onEdit}>
          <Icon name="edit" className="sm" />
        </button>
      )}
      {rollback && (
        <button className="tb" aria-label={t("actions.rollback")} title={t("actions.rollback")} onClick={rollback}>
          <Icon name="undo" className="sm" />
        </button>
      )}
      {fork && (
        <button className="tb" aria-label={t("actions.fork")} title={t("actions.fork")} onClick={fork}>
          <Icon name="branch" className="sm" />
        </button>
      )}
      {/* A reply's row reads right to left (app.css): Copy, then Copy Turn, then when. */}
      {whole && (
        <button
          className="tb"
          aria-label={t("chat.copyTurn")}
          title={t("chat.copyTurnTip")}
          onClick={() => navigator.clipboard.writeText(whole).then(() => (setWholeDone(true), setTimeout(() => setWholeDone(false), 1500)))}
        >
          <Icon name={wholeDone ? "check" : "bubble"} className={`sm ${wholeDone ? "tick-in ok-ic" : ""}`} />
        </button>
      )}
      <button
        className="tb"
        aria-label={t("chat.copy")}
        title={t("chat.copy")}
        onClick={() => navigator.clipboard.writeText(text).then(() => (setDone(true), setTimeout(() => setDone(false), 1500)))}
      >
        <Icon name={done ? "check" : "copy"} className={`sm ${done ? "tick-in ok-ic" : ""}`} />
      </button>
    </div>
  );
}

function SentAt({ at }: { at: Date }) {
  const now = useNow(60_000);
  return <span className="msg-time">{agoText(at, now)}</span>;
}

type Calls = Extract<Step, { kind: "tools" }>["calls"];

/** Tool calls in a row as one grey line ("Read 3 files, ran 1 command"), opened to show each; folded until the owner opens it. */
function ToolGroup({ id, calls, sessionId }: { id: string; calls: Calls; sessionId: string }) {
  return (
    <ToolFold id={id} summary={stepSummary(calls)} running={calls.some((c) => c.running)}>
      {calls.map((c) => (
        <ToolRow key={c.call.callId || String(c.seq)} id={String(c.seq)} call={c.call} result={c.result} resultSeq={c.resultSeq} running={c.running} unknown={c.unknown} sessionId={sessionId} />
      ))}
    </ToolFold>
  );
}

/** Steps in a row as one grey line (`summary`), opened to show each (`children`); folded until opened, as it stays while its row is not drawn (useRowState). */
export function ToolFold({ id, summary, running, children }: { id: string; summary: string; running: boolean; children: ReactNode }) {
  const { t } = useTranslation("session");
  const [open, setOpen] = useRowState(`group:${id}`, false);
  return (
    <div className={`tgroup ${open ? "open" : ""}`}>
      <button className="tg-h" aria-expanded={open} onClick={() => setOpen(!open)}>
        {running && <span className="mini-spin" role="img" aria-label={t("chat.inProgress")} />}
        <span>{summary}</span>
        <Icon name="caret" className="chev" />
      </button>
      {open && <div className="tg-b">{children}</div>}
    </div>
  );
}

/**
 * One tool call: what it did, and its output when opened, read whole then
 * when the conversation holds only its start. Folded until opened, failed
 * ones too; the one running spins.
 */
function ToolRow({ id, call, result, resultSeq, running, unknown, sessionId }: { id: string; call: ToolCall; result: ToolResult | undefined; resultSeq?: bigint; running: boolean; unknown?: boolean; sessionId: string }) {
  const { t } = useTranslation("session");
  const denied = call.decision === "deny";
  const failed = denied || result?.isError === true;
  const [open, setOpen] = useRowState(`tool:${id}`, false);
  // Past about 256 KB: its head and tail, what was left out said between them (工单 #291 #30).
  const whole = useToolOutput(sessionId, result, resultSeq, open, (bytes) => t("chat.outputCut", { size: sizeText(bytes) }));
  // A machine from before whole outputs kept only their start.
  const note = whole.failed ? t("chat.outputUnreadable") : result && !partialOutput(result) && result.truncated ? t("chat.truncated") : "";
  const output = denied ? call.reason : whole.text !== "" ? whole.text + (note ? `\n${note}` : "") : "";
  const trace = autoAllowTrace(call);
  return (
    <ToolLine
      verb={toolVerb(call, running)}
      object={toolSummary(toolObject(call), sessionId)}
      title={call.summary}
      shell={call.kind === "shell"}
      running={running || whole.reading}
      failed={failed}
      output={output}
      unknown={unknown}
      badge={trace ? t("chat.autoAllowedBadge", { category: trace.category }) : undefined}
      open={open}
      onToggle={() => setOpen(!open)}
    />
  );
}

/**
 * A step on its line: its verb, what it acted on (a command as code; `title`, all of it), and what it gave when
 * opened (`output`; nothing to open without one). The one at work spins; a failed one is red. prose: its output is
 * words, not a program's (a thought).
 */
export function ToolLine({ verb, object, title, shell, running, failed, unknown = false, output, badge, open, onToggle, prose = false }: {
  verb: string;
  object: string;
  title: string;
  shell: boolean;
  running: boolean;
  failed: boolean;
  /** Cut short before it answered. */
  unknown?: boolean;
  output: string;
  badge?: string;
  open: boolean;
  onToggle: () => void;
  prose?: boolean;
}) {
  const { t } = useTranslation("session");
  return (
    <div className={`tool ${failed ? "err" : ""} ${prose ? "thought" : ""} ${open && output ? "open" : ""}`}>
      <button className="th" onClick={() => output && onToggle()} aria-expanded={output ? open : undefined}>
        {running && <span className="mini-spin" role="img" aria-label={t("chat.inProgress")} />}
        <span className="vb">{verb}</span>
        {shell ? (
          <code className="sm2 cmd" title={title}>
            <Code text={object} lang="bash" />
          </code>
        ) : (
          <span className="sm2" title={title}>{object}</span>
        )}
        {unknown && <span className="tool-unknown">{t("chat.toolUnknown")}</span>}
        {badge && <span className="tool-trace-pill" data-testid="tool-auto-allow-pill">{badge}</span>}
        {output && <Icon name="caret" className="chev" />}
      </button>
      {output && <div className="out sel-text">{output}</div>}
    </div>
  );
}

/** Failures whose advice already says to send another message. */
const adviceResumes = new Set([
  FailureKind.RATE_LIMIT,
  FailureKind.PROVIDER_ERROR,
  FailureKind.NETWORK,
  FailureKind.CONTEXT_OVERFLOW,
  FailureKind.RESUME_REJECTED,
  FailureKind.AGENT_CRASHED,
  FailureKind.STALLED,
  FailureKind.TIMEOUT,
]);

function sameFailure(a: Failure | undefined, b: Failure | undefined): boolean {
  return !!a && !!b && a.kind === b.kind && a.message === b.message;
}

/**
 * A session that stopped on a failure, where the agent's reply would be: a
 * quiet card telling what happened to the coding agent, what to do when it
 * is the owner's to fix, and that the agent driving the session goes on
 * from here; then Details (the agent's own words, folded) and Archive.
 */
function Failed({ s, failure, grant }: { s: Session; failure: Failure | undefined; grant: string }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const message = failure?.message ?? s.error;
  const kind = failure?.kind ?? FailureKind.UNSPECIFIED;
  const agent = codingAgentTitle(s.agent);
  // 工单 #105: only words the owner can act on; what could not be told apart says the original is in Details, never guesses.
  const unknown = kind === FailureKind.UNKNOWN || kind === FailureKind.UNSPECIFIED || FailureKind[kind] === undefined;
  const advice = unknown ? (message !== "" ? coreT("advice.details") : "") : failure && !adviceResumes.has(kind) ? failureAdvice(failure, agent, s.agent) : "";
  // Not signed in: Claude Code is signed in from here, on its machine, while it still is not (工单 #51, #108).
  const m = st.machines.find((x) => x.machineId === s.machineId);
  const login = kind === FailureKind.AUTH && m && codingBotState(m, s.agent, new Date())?.fix === "claudeLogin";
  // 工单 #182: what the owner can do from here — go on again where it can get past (a short note, as the Overview's
  // retry), or on another model, which is a new conversation (工单 #67 rule 4) carrying this one's context.
  const tc = useTranslation("common").t;
  const [busy, setBusy] = useState(false);
  const canRescue = !!m && (m.online || m.local) && s.status !== SessionStatus.ARCHIVED;
  const mine = s.createdBy === "owner" && !!m && (m.online || m.local) && (s.status === SessionStatus.IDLE || s.status === SessionStatus.CRASHED);
  const a = withCatalogModels(m?.status?.agents.find((x) => x.name === s.agent));
  const runs = listedModel(s.model, a?.models ?? []);
  const others = modelOptions(tc, a, runs).filter((o) => o && o.value !== "" && o.value !== runs);
  const canSwitch = mine && modelSwitchHelps(kind) && others.length > 0 && (!a?.capabilities || a.capabilities.selectModel);
  const rescue = async () => {
    setBusy(true);
    try {
      const to = (await local.rescueSession({ sessionId: s.sessionId, idempotencyKey: crypto.randomUUID() })).session;
      if (to) {
        if (s.createdBy === "owner") {
          try {
            localStorage.setItem(`bot-conv:m:${s.machineId}/${s.agent}`, to.sessionId);
          } catch {
            // Without storage the bot page stays as it was.
          }
        }
        st.show(t("chat.rescuedToast", { title: displayTitle(to) }));
        st.select(to.sessionId, to);
      }
    } catch (e) {
      st.fail(e);
    } finally {
      setBusy(false);
    }
  };
  const retry = () => {
    setBusy(true);
    void st.run(() => local.sendMessage({ sessionId: s.sessionId, text: t("chat.retryPrompt"), attachments: [] }), t("chat.retried")).finally(() => setBusy(false));
  };
  const onModel = async (model: string) => {
    setBusy(true);
    try {
      const prompt = withContext(s, displayTitle(s), t("chat.retryPrompt"));
      const to = (await local.startSession({ machineId: s.machineId, session: { idempotencyKey: crypto.randomUUID(), agent: s.agent, projectId: s.projectId, prompt, model } })).session;
      if (to) {
        st.show(tc("composer.newBecause", { what: tc("composer.param.model") }));
        st.select(to.sessionId, to);
      }
    } catch (e) {
      st.fail(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <FailCard
      headline={failureHeadline(kind, agent, failure?.provider)}
      hints={[advice, s.createdBy === "owner" ? t("chat.resumeYou") : t("chat.resume", { grant: agentName(grant) })]}
      times={<ResetTimes s={s} failure={failure} />}
      message={message}
      actions={
        <>
          {canRescue && (
            <button type="button" className="btn sm primary" data-testid="session-rescue" disabled={busy} onClick={() => void rescue()}>
              <Icon name="retry" className="sm" />
              {t(busy ? "chat.rescuing" : "chat.rescueButton")}
            </button>
          )}
          {login && <ClaudeLogin m={m} waiting={claudeLoginWaiting(m)} />}
          {mine && retryableFailure(kind) && (
            <button className="link" data-testid="failure-retry" disabled={busy} onClick={retry}>{t("chat.retry")}</button>
          )}
          {canSwitch && (
            <Picker chip size="sm" label={t("chat.tryAnotherModel")} placeholder={t("chat.tryAnotherModel")} value="" options={others} onChange={(v) => void onModel(v)} disabled={busy} />
          )}
          {isArchivable(s) && <button className="link" onClick={() => archive(st, s)}>{t("chat.archive")}</button>}
        </>
      }
    />
  );
}

/** Where a conversation stopped on a failure: a quiet card with what happened, what to do (`hints`), then Details (`message`, folded) and `actions`. */
export function FailCard({ headline, hints, times, message, actions }: { headline: string; hints: string[]; times?: ReactNode; message: string; actions?: ReactNode }) {
  const { t } = useTranslation("session");
  const [open, setOpen] = useState(false);
  return (
    <div className="qcard" role="alert">
      <Icon name="alert" className="qf-ic" />
      <div className="qf-main">
        <b className="qf-title">{headline}</b>
        {hints.filter((h) => h !== "").map((h) => <div key={h} className="qf-hint">{h}</div>)}
        {times}
        <div className="qf-act">
          {message !== "" && (
            <button className="link" aria-expanded={open} onClick={() => setOpen(!open)}>
              {t("chat.details")} <Icon name="chevR" className={`sm chev ${open ? "open" : ""}`} />
            </button>
          )}
          {actions}
        </div>
        {open && <div className="qf-raw sel-text">{message}</div>}
      </div>
    </div>
  );
}

/** An earlier failure in the conversation: one red line, its words folded. */
export function FailLine({ id, sessionId = "", turn, failure, title, message }: { id: string; sessionId?: string; turn?: number; failure?: Failure; title?: string; message: string }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const [open, setOpen] = useRowState(`failure:${id}`, false);
  // What happened, in a sentence of its own (工单 #139 P12: "第 1 轮出错：失败 ›", its reason only once opened); the
  // agent's own words stay folded under Details.
  const agent = codingAgentTitle(st.sessions.find((s) => s.sessionId === sessionId)?.agent ?? "");
  const what = title ?? (failure ? failureHeadline(failure.kind, agent, failure.provider) : t("chat.failed"));
  return (
    <div className="qfail past">
      <div className="qf-line">
        <Icon name="info" className="sm" />
        <span>{turn ? t("chat.turnFailed", { turn, title: what }) : what}</span>
        <RetryAt failure={failure} />
        {message !== "" && (
          <button className="link" aria-expanded={open} onClick={() => setOpen(!open)}>
            {t("chat.details")} <Icon name="chevR" className={`sm chev ${open ? "open" : ""}`} />
          </button>
        )}
      </div>
      {open && <div className="qf-raw sel-text">{message}</div>}
    </div>
  );
}

/**
 * An archived session's last line (统一稿 B), in the message box's place: read only, as the other read-only pages say
 * it, and the way to go on with it (unarchive). Moved to another machine (工单 #250), the note over the conversation says so.
 */
function ArchivedFoot({ s, onHeight }: { s: Session; onHeight: (h: number) => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => onHeight(el.offsetHeight));
    ro.observe(el);
    return () => {
      ro.disconnect();
      onHeight(0);
    };
  }, [onHeight]);
  return (
    <div className="mbox" ref={ref}>
      <ReadOnlyFoot text={t(s.workspaceKept ? "chat.archivedKept" : "chat.archived")}>
        <button className="link" onClick={() => unarchive(st, s)}>{t("chat.unarchive")}</button>
      </ReadOnlyFoot>
    </div>
  );
}

/**
 * The bottom of a live turn: a pending question above, what runs now, merged jump-to-bottom, and Interrupt below.
 * boxed: over the session's message box, which says what runs and stops it: the question alone.
 */
function ControlArea({
  s,
  grant,
  events,
  onHeight,
  lift,
  jumpToEnd,
  boxed,
}: {
  s: Session;
  grant: string;
  events: SessionEvent[];
  onHeight: (h: number) => void;
  lift: number;
  jumpToEnd?: { away: boolean; unread: number; toEnd: () => void };
  boxed: boolean;
}) {
  const { t } = useTranslation("session");
  const st = useStore();
  const q = pendingQuestion(s);
  const showMergedJump = !q && Boolean(jumpToEnd?.away);
  if (boxed) return <ControlBar panel={q && <QuestionPanel key={q.questionId} s={s} q={q} />} onHeight={onHeight} lift={lift} />;
  return (
    <ControlBar key={q ? "asks" : "runs"} panel={q && <QuestionPanel key={q.questionId} s={s} q={q} />} onHeight={onHeight} lift={lift}>
      <LiveStatus s={s} grant={grant} events={events} />
      {showMergedJump && (
        <>
          <span className="ctl-sep" />
          <ToBottomButton on live inDock unread={jumpToEnd!.unread} onClick={jumpToEnd!.toEnd} />
        </>
      )}
      {/* 运行条（统一稿 B）：红色淡底的「打断」，快捷键照旧。 */}
      <StopButton onClick={() => interrupt(st, s)} label={t("control.interrupt")} keys={keys("CmdOrCtrl+.")} title={t("control.interruptTitle", { keys: keys("CmdOrCtrl+.") })} />
    </ControlBar>
  );
}

/**
 * The bottom of a live turn, over the conversation: what is asked (`panel`) above, the row of what runs now and how
 * to stop it below; `lift` px higher while a message box is under it.
 */
export function ControlBar({ panel, onHeight, lift = 0, children }: { panel?: ReactNode; onHeight: (h: number) => void; lift?: number; children?: ReactNode }) {
  const { t } = useTranslation("session");
  const ref = useRef<HTMLDivElement>(null);
  useGoes(ref);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    onHeight(el.offsetHeight); // at once: one that takes another's place leaves the conversation where it is
    const ro = new ResizeObserver(() => onHeight(el.offsetHeight));
    ro.observe(el);
    return () => {
      ro.disconnect();
      onHeight(0);
    };
  }, [onHeight]);
  return (
    <div className={`cbar ${panel ? "q" : "run"}`} role="region" aria-label={t("control.label")} ref={ref} style={lift ? { bottom: lift + 8 } : undefined}>
      {panel}
      {children && <div className="cbar-row">{children}</div>}
    </div>
  );
}

/**
 * Where the owner writes to a session the owner started: ↩ sends, ⇧↩ breaks the line, nothing is sent while an
 * input method composes. Sent while a turn runs, the message joins it or runs next, as chosen over the box (工单
 * #302); while the agent asks, it is the answer. Failures become a toast and the text stays.
 */
const MessageBox = memo(MessageBoxView);

/** The composer's live numbers, with the rate of the reply being written: read here, so the composer is not drawn again with it (工单 #291 #26). */
function LiveTelemetry(props: Omit<Parameters<typeof ComposerTelemetry>[0], "draft">) {
  const text = useLiveDraft(useContext(LiveDraftContext));
  return <ComposerTelemetry {...props} draft={props.events ? text : ""} />;
}

/**
 * The message box; drawn again when the session, its events or whether a reply is being written change, not with
 * each word of that reply (工单 #291 #26). Its own text is its own state: typing draws the box, not the conversation.
 */
function MessageBoxView({ s, events, live, onHeight }: { s: Session; events: SessionEvent[]; drafting: boolean; live: boolean; onHeight: (h: number) => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  // What is being written, and the files, kept per conversation while the owner looks elsewhere (工单 #291 #7).
  // Followed across the owner's devices through the session's machine (工单 #296).
  const [text, setText] = useSessionDraft(s);
  const [state, setState] = useState<ComposerState>({ kind: "idle" });
  // After a rollback, the first discarded turn's message, to edit and send again.
  usePrefill(s.sessionId, setText);
  const attach = useAttachments(`session:${s.sessionId}`);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => onHeight(el.offsetHeight));
    ro.observe(el);
    return () => {
      ro.disconnect();
      onHeight(0);
    };
  }, [onHeight]);
  const agent = codingAgentTitle(s.agent);
  // Its model, effort, and mode/permission, data-driven from AgentStatus (#98, #218): changing model or effort (or
  // mode on mode_fixed providers) starts a new conversation with the chosen settings; in-place mode-capable sessions
  // update via local.setSessionMode while continuing in the same session.
  const tc = useTranslation("common").t;
  const tf = useTranslation("firstrun").t;
  const m = st.machines.find((x) => x.machineId === s.machineId);
  const a = withCatalogModels(m?.status?.agents.find((x) => x.name === s.agent));
  const runs = listedModel(s.model, a?.models ?? []);
  const [model, setModel] = useState(runs);
  useEffect(() => setModel(runs), [s.sessionId, runs]);
  const [effort, setEffort] = useState(s.effort);
  useEffect(() => setEffort(s.effort), [s.sessionId, s.effort]);
  const [newMode, setNewMode] = useState<string | null>(null);
  useEffect(() => setNewMode(null), [s.sessionId, s.mode]);
  const [autoAllow, setAutoAllow] = useState(s.acpAutoAllow || "off");
  useEffect(() => setAutoAllow(s.acpAutoAllow || "off"), [s.sessionId, s.acpAutoAllow]);
  const sendKey = useSendKey();

  const efforts = modelEfforts(a, model);
  const hasModes = (a?.modes.length ?? 0) > 0;
  const canSetModeInPlace = (!a?.capabilities || a.capabilities.selectMode) && s.agent !== "deepseek";
  const effectiveMode = newMode ?? s.mode;
  const isAcp = (a?.protocolVersion ?? 0) > 0 || !["claude", "codex", "fake"].includes(s.agent);
  // An ACP agent that switches models within a session takes a model or effort in place, in this conversation (工单
  // #296); another's next message with them starts a follow-on session.
  const switchInPlace = isAcp && Boolean(a?.capabilities?.switchModelInSession);

  const changed: ("model" | "effort" | "mode")[] = [
    ...(model !== runs ? (["model"] as const) : []),
    ...(effort !== s.effort ? (["effort"] as const) : []),
    ...(newMode !== null && newMode !== s.mode ? (["mode"] as const) : []),
  ];
  const other = changed.length > 0;
  const whatChanged = changed
    .map((k) => (k === "mode" && hasPermissionPresets(a?.modes ?? []) ? tc("composer.permission") : tc(`composer.param.${k}`)))
    .join(coreT("conn.listSeparator"));

  const project = st.projects.find((p) => p.machineId === s.machineId && p.projectId === s.projectId);
  const permission = modeChoice(s.agent, effectiveMode, project, a?.modes ?? []);
  const ownMode = a?.own?.mode ? modeLabel(s.agent, a.modes.find((x) => x.id === a.own?.mode) ?? { id: a.own.mode }) : "";
  const modeLabelText = tc(hasPermissionPresets(a?.modes ?? []) ? "composer.permission" : "composer.param.mode");
  const modeOpts: PickerOption<string>[] = [
    { value: "", label: permission.defaultLabel ?? (ownMode ? tc("composer.defaultModeIs", { mode: ownMode }) : tc("composer.defaultMode")) },
    ...(a?.modes ?? []).map((x) => ({ value: x.id, label: modeLabel(s.agent, x), disabled: !permission.within(x.id) })),
    ...(s.agent === "claude" ? [{ value: "\0note", label: tc("composer.claudeModesNote"), disabled: true }] : []),
  ];
  const effortChoices: PickerOption<string>[] = [
    { value: "", label: tc("composer.defaultEffort") },
    ...efforts.map((e) => ({ value: e, label: tf(`prepare.efforts.${e}`, { defaultValue: e }) })),
  ];
  const isFullAccess = Boolean(permission.above) || effectiveMode === "danger-full-access" || effectiveMode === "bypassPermissions";
  const hasModelPicker = (a?.models.length ?? 0) > 0 && (!a?.capabilities || a.capabilities.selectModel || a.capabilities.switchModelInSession);
  const face = modelFace(a, s.agent, model); // icons with a very short mark, as on the phone (工单 #203 B)

  const onPickMode = (next: string) => {
    if (canSetModeInPlace && model === runs && effort === s.effort && newMode === null) {
      if (next === s.mode) return;
      const name = next === "" ? t("inspector.modeDefault") : modeLabel(s.agent, a?.modes.find((x) => x.id === next) ?? { id: next });
      void st.run(() => local.setSessionMode({ sessionId: s.sessionId, mode: next }), t("inspector.modeChanged", { mode: name }));
    } else {
      setNewMode(next === s.mode ? null : next);
    }
  };

  const onPickModel = (next: string) => {
    const nextEff = modelEfforts(a, next);
    const keptEffort = effort && nextEff.includes(effort) ? effort : "";
    if (switchInPlace && next !== "" && model === runs) {
      if (next === runs) return;
      const name = modelOptions(tc, a, runs).find((x) => x?.value === next)?.label ?? next;
      void st.run(() => local.setSessionModel({ sessionId: s.sessionId, model: next, effort: keptEffort }), t("inspector.modelChanged", { model: name }));
      return;
    }
    setModel(next);
    if (effort !== keptEffort) setEffort("");
  };

  const onPickEffort = (next: string) => {
    if (switchInPlace && next !== "" && model === runs) {
      if (next === s.effort) return;
      const name = tf(`prepare.efforts.${next}`, { defaultValue: next });
      void st.run(() => local.setSessionModel({ sessionId: s.sessionId, model: "", effort: next }), t("inspector.effortChanged", { effort: name }));
      return;
    }
    setEffort(next);
  };

  const onPickAutoAllow = (next: string) => {
    setAutoAllow(next);
    if (!other) {
      const label = t(next === "once" ? "inspector.autoAllowOnce" : next === "session" ? "inspector.autoAllowSession" : "inspector.autoAllowOff");
      void st.run(
        () => local.setSessionAutoAllow({ sessionId: s.sessionId, acpAutoAllow: next === "off" ? "" : next }),
        t("inspector.autoAllowChanged", { value: label }),
      );
    }
  };

  const sendWay = useSendWay(other ? undefined : s);
  const elsewhere = useElsewhere(s.machineId);

  // Those the next message carries: not delivered, nor riding on one still queued (工单 #291 #9).
  const notesNow = () => notesToSend(loadNotes(s.sessionId), (id) => desktopOutbox().queued(id)).length;
  const [pendingNotesCount, setPendingNotesCount] = useState(notesNow);
  useEffect(() => {
    const sync = () => setPendingNotesCount(notesNow());
    sync();
    const onChange = (e: Event) => {
      if ((e as CustomEvent<string>).detail === s.sessionId) sync();
    };
    window.addEventListener("aide-diffnotes-changed", onChange);
    return () => window.removeEventListener("aide-diffnotes-changed", onChange);
  }, [s.sessionId]); // eslint-disable-line react-hooks/exhaustive-deps
  const { commands: chatCommands, reload: reloadCommands } = useChatCommands(s.projectId);

  const send = async (overrideText?: string) => {
    if (state.kind === "sending") return;
    setState({ kind: "sending" });
    try {
      const baseText = overrideText ?? text;
      // The notes go with it but are marked only once it went (工单 #291 #9): a failed send takes them again.
      const notes = pendingNotesForMessage(
        s.sessionId,
        (count) => t("changes.intro", { count }),
        (n) => t(n.stale ? "changes.whereStale" : "changes.where", { path: n.path, line: n.line, side: t(n.side === "old" ? "changes.sideOld" : "changes.sideNew") }),
        (id) => desktopOutbox().queued(id),
      );
      const notesChunk = notes.text;
      const finalText = notesChunk ? (baseText.trim() ? `${baseText}\n\n${notesChunk}` : notesChunk) : baseText;
      const sentFiles = attach.files;
      const attachments = await attachmentsOf(sentFiles);
      await rememberSent(attachments);
      if (other) {
        const to = (
          await local.startSession({
            machineId: s.machineId,
            session: {
              idempotencyKey: sendKey.of(finalText, model, effort, effectiveMode, autoAllow, sentFiles.map((d) => d.id)),
              agent: s.agent,
              projectId: s.projectId,
              prompt: finalText,
              model,
              effort,
              mode: effectiveMode,
              acpAutoAllow: isAcp ? (autoAllow === "off" ? "" : autoAllow) : "",
              attachments,
            },
          })
        ).session;
        sendKey.taken();
        if (to) {
          try {
            localStorage.setItem(`bot-conv:m:${s.machineId}/${s.agent}`, to.sessionId); // the bot page goes on in it (Bots.tsx convKey)
          } catch {
            // Without storage the bot page goes on in the one last active: this one.
          }
          st.show(tc("composer.newBecause", { what: whatChanged }));
          st.select(to.sessionId, to);
        }
        markNotesSent(s.sessionId, notes.ids);
      } else {
        const item = desktopOutbox().enqueue(s.sessionId, finalText, attachments, s.progress?.lastEventSeq, sendWay?.way);
        // From here they follow the queued message: delivered once it went, pending again if cancelled (工单 #291 #9).
        markNotesSent(s.sessionId, notes.ids, item.id);
        const now = desktopOutbox().outcome(item.id);
        if (now && now !== "sending") saveNotes(s.sessionId, followOutbox(loadNotes(s.sessionId), { [item.id]: now }));
      }
      // Only what this send took: words and files added while it went stay (工单 #291 #8).
      if (overrideText === undefined) setText((cur) => afterSend(cur, baseText));
      attach.clear(sentFiles.map((d) => d.id));
      setState({ kind: "idle" });
    } catch (e) {
      setState({ kind: "error", text: errorText(e), retry: () => void send(overrideText) });
    }
  };
  const told = sessionParams(s, a?.models);
  const params: Param[] = [
    hasModelPicker
      ? { id: "model", label: tc("composer.param.model"), icon: <AgentLogo agent={face.logo} size={14} />, mark: face.tag || tc("composer.defaultMark"), value: model, options: modelOptions(tc, a, runs), onChange: onPickModel }
      : { id: "model", label: tc("composer.param.model"), icon: <AgentLogo agent={s.agent} size={14} />, mark: told.model, value: s.model, said: told.model, options: [], onChange: () => {} },
    ...(efforts.length > 0
      ? [{ id: "effort", label: tc("composer.param.effort"), mark: effortMark(tc, effort), value: effort, options: effortChoices, onChange: onPickEffort, row: true }]
      : told.effort ? [{ id: "effort", label: tc("composer.param.effort"), mark: told.effort, value: s.effort, said: told.effort, options: [], onChange: () => {} }] : []),
    ...(hasModes
      ? [{ id: "mode", label: modeLabelText, icon: <Icon name="shield" className="sm" />, caution: isFullAccess, value: effectiveMode, options: modeOpts, onChange: onPickMode }]
      : []),
    ...(isAcp && (effectiveMode === "workspace-write" || s.acpAutoAllow !== "")
      ? [{ id: "auto", label: t("chat.autoAllowChip"), row: true, value: autoAllow, options: [
          { value: "off", label: t("inspector.autoAllowOff") },
          { value: "once", label: t("inspector.autoAllowOnce") },
          { value: "session", label: t("inspector.autoAllowSession") },
        ], onChange: onPickAutoAllow }]
      : []),
  ];
  return (
    <div className="mbox" ref={ref}>
      {live && <LiveNotes s={s} />}
      {pendingNotesCount > 0 && (
        <div className="mbox-diff-notes" data-testid="pending-diff-notes">
          <Icon name="diff" className="sm" />
          <span>{t("changes.attachedOnSend", { count: pendingNotesCount })}</span>
        </div>
      )}
      <ChatCommandsBar
        commands={chatCommands}
        onFill={(p) => setText((cur) => (cur ? `${cur}\n${p}` : p))}
        onSendDirect={(p) => void send(p)}
      />
      <Composer
        value={text}
        onChange={(v) => (setText(v), state.kind === "error" && setState({ kind: "idle" }))}
        onSend={() => void send()}
        placeholder={t("composer.label", { agent })}
        to={elsewhere}
        run={live && (
          <RunNow word={s.status === SessionStatus.RUNNING ? t("control.working", { agent }) : statusTitle(s.status)} onStop={() => interrupt(st, s)} keys={keys("CmdOrCtrl+.")} asks={!!pendingQuestion(s)}>
            <RunClock s={s} events={events} />
          </RunNow>
        )}
        plus={[{ id: "commands", label: t("extras.commandsManage"), icon: "bolt", run: () => st.set({ sheet: { kind: "chatCommands", projectId: s.projectId, reload: reloadCommands } }) }]}
        way={sendWay && <SendWayChooser agent={agent} {...sendWay} />}
        sendLabel={sendWay?.label}
        state={state}
        attach={attach}
        images={a?.capabilities?.images ?? true}
        commands={sessionCommands(st, s, setText, chatCommands, (p) => void send(p))}
        why={
          permission.above
            ? { text: permission.above, tone: "warn" }
            : other
              ? { text: tc("conv.willStartNew", { what: whatChanged }), tone: "quiet" }
              : undefined
        }
        chips={<ParamPill params={params} onOpen={() => freshModels(m)} />}
        telemetry={<LiveTelemetry machineId={s.machineId} agent={a} modelId={model} session={other ? undefined : s} events={other ? undefined : events} />}
      />
    </div>
  );
}

/** How long the turn has run, or, before it does, what it is at: ticks by itself, so the box is not drawn each second. */
function RunClock({ s, events }: { s: Session; events: SessionEvent[] }) {
  const now = useNow(1000);
  if (s.status === SessionStatus.RUNNING) return <span className="el">{clockText(elapsedSeconds(turnStart(s, events), now))}</span>;
  return <span className="el">{statusTitle(s.status)}</span>;
}

/** Over the message box, what the edge light and the clock can't say of the turn: a phase of its start, quiet too long, its machine out of touch. */
function LiveNotes({ s }: { s: Session }) {
  const v = useStateView(s);
  const phase = phaseText(s);
  const note =
    s.status === SessionStatus.UNSPECIFIED ? stateLine(v)
    : s.status === SessionStatus.RUNNING ? (v.link === SessionLink.STALLED ? coreT("link.quiet", { ago: durationText(v.quietMs) }) : "")
    : s.status !== SessionStatus.WAITING_INPUT && phase !== statusTitle(s.status) ? phase
    : "";
  const spans = LostSpans({ s });
  if (!note && !spans) return null;
  return <div className="mbox-live">{note && <span>{note}</span>}{spans}</div>;
}

function LiveStatus({ s, grant, events }: { s: Session; grant: string; events: SessionEvent[] }) {
  const { t } = useTranslation("session");
  const now = useNow(1000);
  const v = useStateView(s);
  switch (s.status) {
    case SessionStatus.WAITING_INPUT:
      return (
        <>
          <StatusDot s={s} />
          <b>{t("waiting")}</b>
          <span className="ph">{t("control.waitingDetail", { grant, turn: currentTurn(s) })}</span>
        </>
      );
    case SessionStatus.RUNNING:
      return (
        <>
          <span className="live-logo"><AgentLogo agent={s.agent} size={18} /></span>
          <b>{t("control.working", { agent: codingAgentTitle(s.agent) })}</b>
          <span className="el">{clockText(elapsedSeconds(turnStart(s, events), now))}</span>
          {v.link === SessionLink.STALLED && <span className="ph">{coreT("link.quiet", { ago: durationText(v.quietMs) })}</span>}
          <LostSpans s={s} />
        </>
      );
    case SessionStatus.UNSPECIFIED: // its machine cannot be read now: what was last known, and since when
      return (
        <>
          <StatusDot s={s} />
          <b>{stateLine(v)}</b>
          <LostSpans s={s} />
        </>
      );
    default:
      return (
        <>
          <span className="live-logo"><AgentLogo agent={s.agent} size={18} /></span>
          <b>{statusTitle(s.status)}</b>
          {phaseText(s) !== statusTitle(s.status) && <span className="ph">{phaseText(s)}</span>}
          <LostSpans s={s} />
        </>
      );
  }
}

/** When the session's machine was out of touch while the session was there (the last such time), kept after it is back. */
function LostSpans({ s }: { s: Session }) {
  const st = useStore();
  const spans = lostDuring(st.machines.find((m) => m.machineId === s.machineId), s);
  const last = spans.at(-1);
  if (!last) return null;
  const hm = (d: Date) => d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  const text = last.to ? coreT("link.lostSpan", { from: hm(last.from), to: hm(last.to) }) : coreT("link.lostSpanOpen", { from: hm(last.from) });
  return <span className="ph lostspan" title={spans.map((x) => `${hm(x.from)}–${x.to ? hm(x.to) : ""}`).join(coreT("conn.listSeparator"))}>{text}</span>;
}

/** When the turn in progress started: from its events, or as its machine says (its start not read yet, 工单 #308), else when the session was created. */
export function turnStart(s: Session, events: SessionEvent[]): Date {
  return turnStartedAt(events) ?? dateOf(s.progress?.turnStartedAt) ?? createdDate(s);
}


/** What waits on the machine for the next turn (工单 #302), in the order the agent will be given it. */
function QueuedRows({ items, starter, clients }: { items: QueuedMessage[]; starter: string; clients: Client[] }) {
  const { t } = useTranslation("session");
  return (
    <div className="outbox-list" data-testid="queued-list" aria-live="polite">
      {items.map((q, i) => {
        const by = writtenBy(q.from, q.fromName, starter, clients, t("chat.fromYou"));
        return (
          <div key={q.clientMessageIds[0] ?? i} className="outbox-item outbox-waiting">
            {by && <div className="um-by">{by}</div>}
            <div className="ubub">
              <div className="umsg">{userWords(q.text, q.attachments.length)}</div>
              {q.attachments.length > 0 && <div className="outbox-meta">{t("chat.outbox.attachments", { count: q.attachments.length })}</div>}
              <div className="outbox-meta outbox-wait">
                <Icon name="clock" className="sm" />
                {t(q.route === MessageRoute.STEER_FAILED ? "way.waitingSteerFailed" : "way.waiting")}
              </div>
            </div>
          </div>
        );
      })}
    </div>
  );
}

/** Local outbound queue items shown inline with truthful delivery state (工单 #115). */
function OutboxRows({ items }: { items: OutboxMessage[] }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const q = desktopOutbox();
  return (
    <div className="outbox-list" data-testid="outbox-list" aria-live="polite">
      {q.persistError !== "" && items.some((x) => x.status !== "sent") && (
        <div className="outbox-meta" role="alert">{t("chat.outbox.notKept", { error: q.persistError })}</div>
      )}
      {items.map((item) => {
        const statusLabel =
          item.status === "sending"
            ? t("chat.outbox.sending")
            : item.status === "sent"
              ? t("chat.outbox.sent")
              : item.status === "failed"
                ? t("chat.outbox.failed")
                : item.error
                  ? t("chat.outbox.waitingReconnect")
                  : t("chat.outbox.pending");
        const unsent = item.status === "failed" || item.status === "pending";
        return (
          <div
            key={item.id}
            className={`row u outbox-item outbox-${item.status}`}
            data-outbox-seq={item.clientSeq}
            data-outbox-status={item.status}
          >
            <div className="ubub">
              <div className="umsg">{item.text}</div>
              {item.attachments.length > 0 && (
                <div className="outbox-meta">{t("chat.outbox.attachments", { count: item.attachments.length })}</div>
              )}
              {item.attachmentsLost ? (
                <div className="outbox-meta" role="alert">{t("chat.outbox.attachmentsLost")}</div>
              ) : (
                item.status !== "sent" && item.attachments.length > 0 && q.persistError === "" && q.keeping(item.id) === "memory" && (
                  <div className="outbox-meta">{t("chat.outbox.memoryOnly")}</div>
                )
              )}
              <div className="outbox-meta" style={{ fontSize: "12px", marginTop: "4px", display: "flex", gap: "8px", alignItems: "center", flexWrap: "wrap" }}>
                <span>#{item.clientSeq} · {item.way ? `${t(`way.${item.way}`)} · ` : ""}{statusLabel}</span>
                {/* The transport's own error is the log's (工单 #139): the state above says what it means. */}
                {unsent && (
                  <>
                    {!item.attachmentsLost && (
                      <button type="button" className="link" onClick={() => q.retry(item.id)}>
                        {t("chat.outbox.retry")}
                      </button>
                    )}
                    {/* A send tried before may have reached the machine without its answer coming back: said so. */}
                    {/* Sent by the time it was pressed: it goes on, and is not said to be cancelled (工单 #297 #38). */}
                    <button type="button" className="link" onClick={() => q.remove(item.id) || st.show(t("chat.outbox.cantCancel"))}>
                      {item.attempted ? t("chat.outbox.cancelMaybeSent") : t("chat.outbox.cancel")}
                    </button>
                  </>
                )}
              </div>
            </div>
          </div>
        );
      })}
    </div>
  );
}
