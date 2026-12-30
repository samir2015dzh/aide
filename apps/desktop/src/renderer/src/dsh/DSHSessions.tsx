import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Picker } from "../Picker";
import { Icon } from "../icons";
import { ToolRow } from "./ToolRow";
import { AgentText, CompactedNote, FailLine, TimeLine, UserBubble } from "../session/Chat";
import { ToBottomStick, useFollowEnd } from "../session/FollowEnd";
import { followRows } from "../session/followEndLogic";
import { ReadRows, turnShows } from "../session/ReadRows";
import { readRows, type ReadRow } from "../session/readOnlyRows";
import { attachmentsOf, Composer as ChatComposer, useAttachments, type ComposerState } from "../bots/Composer";
import { WritesTo } from "../MachineTag";
import { ContextStrip, RunBar, SessionHead } from "../SessionHead";
import { useTranslation } from "react-i18next";
import { bridgeSilentText, dateOf, failureHeadline, groupSteps, isInterruption, lostLine, modeLabel, transcript, turnTexts, type SendWay } from "@aide/core";
import { FailureKind } from "@aide/proto/session";
import { DSHBridgeInstallState, DSHSessionState, type DSHBridge, type DSHBridgeInstall, type DSHSessionOptionsResponse, type DSHSessionQueueResponse, type PrepareDSHBridgeResponse } from "@aide/proto/machine";
import type { DSHSessionEntry } from "@aide/proto/local";
import { EventView, type SessionEvent } from "@aide/proto/session";
import { local } from "../api";
import { bridgeView, dshEffortFor, dshFilesNeed, dshJustSent, dshModelChoices, dshModelValue, dshPickedModel, dshQueueNeed, dshWaiting, newRequestId, retryKeepsId, type JustSent } from "../dshTakeover";
import { WaitingRows } from "./WaitingRows";
import { SendWayChooser } from "../session/SendWay";
import { effortMark } from "../modelOptions";
import { Switch } from "../settings/common";
import { errorText, useNow } from "../store";
import { withEarlier, withLater } from "../eventPages";
import "./dsh.css";

// DeepSeek Harness's own sessions on the owner's machines: those opened in DSH Desktop, or by another
// tool, which Aide did not start, listed on DSH's bot page (工单 #76, bots/OwnSessions.tsx), and here
// what DSH wrote of each. Read only, until the owner takes one over (docs/dsh-takeover.md): then Aide
// sends it their messages through the bridge plugin in DSH Desktop: into the turn that runs, or queued
// after it, as DSH queues its own; what waits is shown under what was written (WaitingRows). A machine that can't be reached keeps its sessions as last read, lost: their
// state is last known, never shown as what they do now (docs/session-states.md), and nothing can be
// sent to them.

const stateClass: Record<DSHSessionState, string> = {
  [DSHSessionState.DSH_SESSION_STATE_UNSPECIFIED]: "unknown",
  [DSHSessionState.DSH_SESSION_STATE_RUNNING]: "running",
  [DSHSessionState.DSH_SESSION_STATE_IDLE]: "idle",
  [DSHSessionState.DSH_SESSION_STATE_ENDED]: "ended",
};

const pageSize = 200;

/** How often a session taken over is read again while something of it moves: a turn, or a message that waits. */
const followMs = 3000;

/** A DSH session's state in DSH's words; its machine lost, that word as last known (docs/session-states.md). */
export function useDSHStateText(): (e: DSHSessionEntry) => string {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  return (e) => {
    const s = e.session!;
    const said =
      s.state === DSHSessionState.DSH_SESSION_STATE_RUNNING
        ? t("dsh.running")
        : s.state === DSHSessionState.DSH_SESSION_STATE_IDLE
          ? t("dsh.idle")
          : s.state === DSHSessionState.DSH_SESSION_STATE_ENDED
            ? t(s.turnOpen ? "dsh.endedMidTurn" : "dsh.ended")
            : t("dsh.unknown");
    const read = dateOf(e.readAt);
    return e.lost ? lostLine(said, read ? now.getTime() - read.getTime() : 0) : said;
  };
}

/** The dot of a DSH session's state. */
export const dshDot = (e: DSHSessionEntry) => (e.lost ? "lost" : stateClass[e.session!.state]);

/** A DSH session's header (统一稿 B): the way back, DSH's face with the state's dot, the title, its line, the machine. */
function DSHHead({ entry, state, line, lineTitle, onBack }: { entry: DSHSessionEntry; state: string; line: string; lineTitle: string; onBack?: () => void }) {
  const { t } = useTranslation("common");
  const s = entry.session!;
  return (
    <SessionHead
      className="conv-head dsh-head"
      agent="deepseek"
      dot={<i className={`dsh-dot ${dshDot(entry)}`} role="img" aria-label={state} />}
      title={s.title || s.sessionId}
      line={line}
      lineTitle={lineTitle}
      machineId={entry.machineId}
      back={onBack && { to: t("own.back"), onClick: onBack }}
    />
  );
}

/** A session whose machine can't be reached: what was last read of it, and that its content waits for the machine. */
export function LostSession({ entry, stateText, onBack }: { entry: DSHSessionEntry; stateText: string; onBack?: () => void }) {
  const { t } = useTranslation("common");
  const s = entry.session!;
  const fullMeta = [stateText, entry.machineName, s.cwd].filter(Boolean).join(" · ");
  const shortMeta = [stateText, baseName(s.cwd)].filter(Boolean).join(" · ");
  return (
    <>
      <DSHHead entry={entry} state={stateText} line={shortMeta} lineTitle={fullMeta} onBack={onBack} />
      <ContextStrip path={s.cwd} tag={t("readOnly.tag")} />
      <div className="dsh-scroll">
        <div className="dsh-col">
          <p className="dsh-empty">{t("dsh.lostNote", { name: entry.machineName || entry.machineId })}</p>
        </div>
      </div>
    </>
  );
}

export function baseName(p: string): string {
  const parts = p.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

/**
 * What DSH wrote of one session, newest page first; earlier pages on request. Taken over, a box to send
 * it messages and a way to stop its turn. changed: the list should be read again.
 */
export function DSHTranscript({
  entry,
  stateText,
  bridge,
  changed,
  onBack,
}: {
  entry: DSHSessionEntry;
  stateText: string;
  bridge: DSHBridge | undefined;
  changed: () => void;
  onBack?: () => void;
}) {
  const { t } = useTranslation("common");
  const s = entry.session!;
  const [events, setEvents] = useState<SessionEvent[]>([]);
  const [more, setMore] = useState(false);
  const [error, setError] = useState(s.error);
  const scrollRef = useRef<HTMLDivElement>(null);
  // The scroller as an element too, for the rows' window (ReadRows).
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const scrollTo = useCallback((el: HTMLDivElement | null) => {
    scrollRef.current = el;
    setScroller(el);
  }, []);
  // first: the first event held when it was taken; the place is kept once an earlier page went before it.
  const prependSnap = useRef<{ height: number; top: number; first: bigint } | null>(null);
  const read = useCallback(
    (beforeSeq: bigint) =>
      local.readDSHSession({ machineId: entry.machineId, sessionId: s.sessionId, beforeSeq, limit: pageSize, view: EventView.FULL }).then(
        (r) => {
          // An earlier page goes in once, before what is held (工单 #291 #15).
          if (beforeSeq === 0n) prependSnap.current = null;
          setEvents((old) => (beforeSeq > 0n ? withEarlier(old, r.events, beforeSeq) : r.events));
          setMore(r.hasMoreBefore);
          setError(r.session?.error ?? "");
        },
        (e) => {
          prependSnap.current = null;
          setError(errorText(e));
        },
      ),
    [entry.machineId, s.sessionId],
  );
  // Once read, what DSH wrote since is read after the last event shown, as on Claude Code's page: the earlier pages
  // read stay, and so does the place (工单 #291 #15). DSH's log only grows.
  const lastSeq = useRef(0n);
  lastSeq.current = events.length ? events[events.length - 1].seq : 0n;
  const readOn = useCallback(
    (afterSeq: bigint) =>
      local.readDSHSession({ machineId: entry.machineId, sessionId: s.sessionId, afterSeq, limit: pageSize, view: EventView.FULL }).then(
        (r) => {
          if (r.hasMoreAfter) return read(0n); // more came than a page: its last page, as when opened
          if (r.events.length) setEvents((old) => withLater(old, r.events));
          setError(r.session?.error ?? "");
        },
        (e) => setError(errorText(e)),
      ),
    [entry.machineId, s.sessionId, read],
  );
  useEffect(() => {
    if (lastSeq.current > 0n) void readOn(lastSeq.current);
    else void read(0n);
  }, [read, readOn, s.lastActivityAt?.seconds]);
  const [takeover, setTakeover] = useState(s.takeover);
  // What waits in it (DSHBridge.queue), as last asked; undefined: not known, or its plugin can't say.
  const [queue, setQueue] = useState<DSHSessionQueueResponse>();
  const [justSent, setJustSent] = useState<JustSent>();
  const canQueue = takeover && bridgeView(bridge).ok && !!bridge?.queue;
  // The queue first, then what DSH wrote: a message it took up in between is seen once it is written, never lost.
  const askQueue = useCallback(
    async () => (canQueue ? local.dSHSessionQueue({ machineId: entry.machineId, sessionId: s.sessionId }).catch(() => undefined) : undefined),
    [canQueue, entry.machineId, s.sessionId],
  );
  const follows = useCallback(async () => {
    const q = await askQueue();
    await (lastSeq.current > 0n ? readOn(lastSeq.current) : read(0n));
    setQueue(q);
  }, [askQueue, read, readOn]);
  useEffect(() => {
    let on = true;
    void askQueue().then((q) => on && setQueue(q));
    return () => void (on = false);
  }, [askQueue, s.lastActivityAt?.seconds]);
  const waiting = useMemo(() => dshWaiting(events, queue?.items ?? []), [events, queue]);
  const pending = useMemo(() => dshJustSent(events, queue?.items ?? [], justSent), [events, queue, justSent]);
  useEffect(() => {
    if (justSent && (!pending || pending.inQueue !== justSent.inQueue)) setJustSent(pending);
  }, [justSent, pending]);
  // As the plugin says it of now; else as DSH's log has it.
  const running = queue ? queue.running : s.state === DSHSessionState.DSH_SESSION_STATE_RUNNING;
  const moves = takeover && (running || waiting.length > 0 || pending !== undefined);
  useEffect(() => {
    if (!moves) return;
    const i = setInterval(() => void follows(), followMs);
    return () => clearInterval(i);
  }, [moves, follows]);
  // Worked out again only as events come, not as the page around them draws again (工单 #291 #31).
  const items = useMemo(() => transcript(events, running), [events, running]);
  // Each finished turn's words, as a session's page has them: Copy Turn, and what the reply handed over (工单 #248).
  const turns = useMemo(() => turnTexts(groupSteps(transcript(events, running)), running), [events, running]);
  // Rows that draw nothing left out (an empty row would still take a gap).
  const rows = useMemo(() => readRows(items, !running).filter((r) => dshDraws(r) && turnShows(r)), [items, running]);
  const row = useCallback(
    ({ it, i, previous, end }: ReadRow) => {
      switch (it.kind) {
        case "turn":
          return <TimeLine at={it.at} previous={previous} />;
        case "user": {
          // Typed in DSH, or sent from Aide (taken over): by the owner, or by one of their agents, named.
          const via =
            it.from === "owner"
              ? t("dsh.viaAide")
              : it.from !== ""
                ? t("dsh.viaAideBy", { name: it.fromName || it.from })
                : undefined;
          return (
            <div className="dsh-msg user">
              <UserBubble text={it.text} at={it.at} by={via} files={it.attachments} />
            </div>
          );
        }
        case "agent":
          return <AgentText text={it.text} end={end} turn={end ? turns.get(it.seq) : undefined} at={it.at} seq={it.seq} />;
        case "tool":
          return <ToolRow call={it.call} result={it.result} />;
        case "compacted":
          // DSH compacted the conversation here (工单 #292), as a session's page says it.
          return <CompactedNote at={it.at} />;
        case "turnEnd":
          // A turn stopped (in DSH, or from here) or cut short by DSH's process exiting is said as DSH says it, not
          // as a failure (工单 #171): with what came after, both sides' words explain each other.
          if (isInterruption(it.end.failure)) return <p className="dsh-msg end tnote">{t("dsh.turnStopped")}</p>;
          if (it.end.failure?.kind === FailureKind.AGENT_CRASHED)
            return (
              <p className="dsh-msg end tnote">
                {t("dsh.turnCut")}
                {items.slice(i + 1).some((x) => x.kind === "turn") && <> {t("dsh.turnCutResumed")}</>}
              </p>
            );
          // 工单 #105: what happened in words, DSH's own message folded under Details.
          return it.end.isError ? (
            <FailLine id={`dsh:${s.sessionId}:${it.seq}`} title={it.end.failure ? failureHeadline(it.end.failure.kind, "DSH", it.end.failure.provider) : t("dsh.turnFailed")} message={it.end.failure?.message ?? ""} />
          ) : null;
        default:
          return null;
      }
    },
    [t, turns, items, s.sessionId],
  );
  // At the end it follows what comes in; read above, it stays, and the way back counts what came (工单 #241).
  const follow = useFollowEnd(scrollRef, useMemo(() => followRows(items), [items]));
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const snap = prependSnap.current;
    if (snap && events.length && events[0].seq !== snap.first) {
      el.scrollTop = el.scrollHeight - snap.height + snap.top;
      prependSnap.current = null;
      return;
    }
    follow.stick();
  }, [events]);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => follow.stick());
    ro.observe(el);
    // What is written can grow after it came (fonts, formulas, diagrams): the end stays in view while at it.
    if (el.firstElementChild) ro.observe(el.firstElementChild);
    return () => ro.disconnect();
  }, []);
  // One earlier page at a time: the button waits for it (工单 #291 #15).
  const [earlier, setEarlier] = useState(false);
  const earlierRef = useRef(false);
  const loadEarlier = () => {
    if (!events.length || earlierRef.current) return;
    const el = scrollRef.current;
    if (el) prependSnap.current = { height: el.scrollHeight, top: el.scrollTop, first: events[0].seq };
    earlierRef.current = true;
    setEarlier(true);
    void read(events[0].seq).finally(() => ((earlierRef.current = false), setEarlier(false)));
  };
  const [asking, setAsking] = useState(false);
  const [switchError, setSwitchError] = useState("");
  useEffect(() => setTakeover(s.takeover), [s.takeover]);
  const setOn = (on: boolean) => {
    setSwitchError("");
    local.setDSHTakeover({ machineId: entry.machineId, sessionId: s.sessionId, on }).then(
      (r) => (setTakeover(r.session?.takeover ?? on), setAsking(false), changed()),
      (e) => setSwitchError(errorText(e)),
    );
  };
  const fullMeta = [stateText, entry.machineName, s.cwd].filter(Boolean).join(" · ");
  const shortMeta = [stateText, baseName(s.cwd)].filter(Boolean).join(" · ");
  return (
    <>
      <DSHHead entry={entry} state={stateText} line={shortMeta} lineTitle={fullMeta} onBack={onBack} />
      <ContextStrip path={s.cwd} tag={t(takeover ? "readOnly.takenOver" : "readOnly.tag")} tone={takeover ? "accent" : ""} />
      <div className="dsh-scroll" ref={scrollTo}>
        <div className="dsh-col" role="log" aria-label={s.title || t("dsh.title")}>
          {error && <p className="dsh-msg end err">{error}</p>}
          {more && (
            <button type="button" className="btn sm dsh-earlier" onClick={loadEarlier} disabled={earlier} aria-busy={earlier}>
              {t("dsh.earlier")}
            </button>
          )}
          {/* Only the rows near what is in sight drawn (工单 #291 #31). */}
          <ReadRows scroller={scroller} rows={rows} row={row} />
          {items.length === 0 && !error && !pending && waiting.length === 0 && <p className="dsh-empty">{t("dsh.empty")}</p>}
          {takeover && (waiting.length > 0 || (pending && !pending.inQueue)) && (
            <WaitingRows machineId={entry.machineId} sessionId={s.sessionId} items={waiting} running={running} just={pending?.inQueue ? undefined : pending} changed={(q) => (q ? setQueue(q) : void follows())} />
          )}
        </div>
        <ToBottomStick follow={follow} />
      </div>
      {/* Always there (the owner's ruling, 2026-11-21): read only until taken over, the switch in it, beside sending. */}
      <DSHComposer
        entry={entry}
        bridge={bridge}
        running={running}
        takeover={takeover}
        asking={asking}
        switchError={switchError}
        ask={(on) => (on ? setAsking(true) : (setAsking(false), setOn(false)))}
        confirm={() => setOn(true)}
        cancel={() => setAsking(false)}
        sent={(m) => {
          if (m) setJustSent({ ...m, after: lastSeq.current, inQueue: false });
          // Stopped by a plugin before 0.10.0, DSH also dropped what waited: it never comes.
          else if (!canQueue) setJustSent(undefined);
          follow.toEnd();
          changed();
          void follows();
          setTimeout(() => void follows(), 1500);
        }}
        failed={changed}
      />
    </>
  );
}

/** Whether a row of DSH's draws anything: a turn that ended well needs no line. */
function dshDraws({ it }: ReadRow): boolean {
  if (it.kind === "turnEnd") return isInterruption(it.end.failure) || it.end.failure?.kind === FailureKind.AGENT_CRASHED || it.end.isError;
  return it.kind === "turn" || it.kind === "user" || it.kind === "agent" || it.kind === "tool" || it.kind === "compacted";
}

/**
 * Installing the bridge plugin (工单 #59): one button hands it to DSH on that machine, which installs it, finds and
 * clears what stops it, restarts DSH Desktop and tells Aide how it went; the row above follows by itself. The way by
 * hand (prepare the package, install it in DSH Desktop's Plugins page) stays, folded, for when DSH can't do it.
 */
export function Install({ machineId, onPrepared, packagePath, install, reinstall = false, said = true }: {
  machineId: string; onPrepared?: () => void; packagePath?: string; install?: DSHBridgeInstall;
  /** It is installed and does not come up (工单 #307), said above: installing it again, whatever its last install came to. */
  reinstall?: boolean;
  /** The row above already says how the install goes (the Connect page); false: this says it. */
  said?: boolean;
}) {
  const { t } = useTranslation("common");
  const [prepared, setPrepared] = useState<PrepareDSHBridgeResponse>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const handOver = () => {
    setBusy(true);
    setError("");
    local.installDSHBridge({ machineId }).then(
      () => (setBusy(false), onPrepared?.()),
      (e) => (setError(errorText(e)), setBusy(false)),
    );
  };
  const prepare = () => {
    setBusy(true);
    setError("");
    local.prepareDSHBridge({ machineId }).then(
      (r) => (setPrepared(r), setBusy(false), onPrepared?.()),
      (e) => (setError(errorText(e)), setBusy(false)),
    );
  };
  const at = install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RUNNING;
  const pkg = prepared?.packagePath ?? packagePath;
  const state = !said && !reinstall && install && install.state !== DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_DONE
    ? t(`dsh.install.state.${DSHBridgeInstallState[install.state]}`, { defaultValue: "" }) + install.reason
    : "";
  return (
    <div className="dsh-install" role="region" aria-label={t("dsh.install.title")}>
      {state && <p className={`dsh-install-state ${install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED ? "warn" : ""}`} role="status">{state}</p>}
      <div className="conn-acts">
        {!at && (
          <button className="btn sm primary" onClick={handOver} disabled={busy}>
            {busy ? t("dsh.install.handing") : reinstall ? t("dsh.install.reinstall") : install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED ? t("dsh.install.again") : t("dsh.install.handOver")}
          </button>
        )}
        {install?.sessionId && (
          <button className="btn sm" onClick={() => window.aide?.showInMain({ session: install.sessionId })}>{t("dsh.install.openTask")}</button>
        )}
        {!at && <span className="muted">{t("dsh.install.handOverNote")}</span>}
      </div>
      {/* Where this install works (工单 #283): Aide's own project, named, and what becomes of it. */}
      <p className="dsh-install-where muted">{t("dsh.install.where")}</p>
      {error && <span className="err" role="alert">{error}</span>}
      <details className="dsh-manual">
        <summary>{t("dsh.install.manual")}</summary>
        {!pkg ? (
          <button className="btn sm" onClick={prepare} disabled={busy}>{busy ? t("dsh.install.preparing") : t("dsh.install.prepare")}</button>
        ) : (
          <ol>
            {prepared && <li>{t("dsh.install.backedUp", { count: prepared.backedUp.length, dir: prepared.backupDir })}</li>}
            {prepared && !prepared.desktopProfile && <li className="warn">{t("dsh.install.noProfile")}</li>}
            <li>
              {t("dsh.install.step")}
              <span className="dsh-path">
                <span className="mono sel-text">{pkg}</span>
                <button className="btn sm" onClick={() => navigator.clipboard.writeText(pkg).then(() => setCopied(true))}>
                  {copied ? t("dsh.install.copied") : t("dsh.install.copy")}
                </button>
              </span>
            </li>
            <li>{t("dsh.install.restart")}</li>
          </ol>
        )}
      </details>
    </div>
  );
}

/**
 * Taken over: the owner's message to the session, sent through the bridge plugin in DSH Desktop. While
 * a turn runs it goes into that turn or waits for the next one, as the owner chooses (it waits, with a
 * plugin before 0.10.0). A failure says what to do and keeps the text; a timeout keeps the message's id
 * too, so sending again can't make two.
 */
function DSHComposer({
  entry,
  bridge,
  running,
  takeover,
  asking,
  switchError,
  ask,
  confirm,
  cancel,
  sent,
  failed,
}: {
  entry: DSHSessionEntry;
  bridge: DSHBridge | undefined;
  running: boolean;
  takeover: boolean;
  asking: boolean;
  switchError: string;
  ask: (on: boolean) => void;
  confirm: () => void;
  cancel: () => void;
  /** m: the message that went; none: the turn was stopped. */
  sent: (m?: Pick<JustSent, "requestId" | "text" | "files" | "steered">) => void;
  failed: () => void;
}) {
  const { t } = useTranslation("common");
  const tf = useTranslation("firstrun").t;
  const ts = useTranslation("session").t;
  const s = entry.session!;
  const b = bridgeView(bridge);
  // As in Aide's own sessions (工单 #302): into the turn unless the owner chose otherwise, which holds for that turn.
  const [chosenWay, setWay] = useState<SendWay>();
  useEffect(() => {
    if (!running) setWay(undefined);
  }, [running]);
  const queueNeed = takeover && b.ok && bridge ? dshQueueNeed(bridge) : "";
  const way: SendWay | undefined = takeover && b.ok && running && queueNeed === "" ? (chosenWay ?? "steer") : undefined;
  // Installed and not coming up, or not answering for all the machine can tell (工单 #307): installing it again, here;
  // an install of it under way or failed says so here too.
  const reinstall = b.key === "silent" || b.key === "noAnswer";
  const installShown = b.key === "notRunning" && (bridge?.install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RUNNING || bridge?.install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED);
  const [text, setText] = useState("");
  const reqId = useRef("");
  // Files with a message (工单 #315), where the plugin there takes them: an older one is said, with the way to the new
  // one above the box; so is an older Aide on that machine, which would drop them without a word.
  const need = b.ok && bridge ? dshFilesNeed(bridge) : "";
  const attach = useAttachments(undefined, need && t(need === "plugin" ? "dsh.filesPluginOld" : "dsh.filesMachineOld"));
  useEffect(() => void (reqId.current = ""), [attach.files]); // with other files, another message
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  // Messages and stops so far: an answer that comes after a later one started does not say over it.
  const acts = useRef(0);
  // What the session may go on with (DSH's models and permission presets), and the owner's choice: "" keeps it as it is.
  const [options, setOptions] = useState<DSHSessionOptionsResponse>();
  const [model, setModel] = useState("");
  // Its effort, a control of its own (工单 #226); undefined: the one it runs.
  const [effortPicked, setEffort] = useState<string>();
  const [permission, setPermission] = useState("");
  useEffect(() => {
    if (!b.ok || !takeover) return;
    local.dSHSessionOptions({ machineId: entry.machineId, sessionId: s.sessionId }).then(setOptions, () => setOptions(undefined));
  }, [b.ok, takeover, entry.machineId, s.sessionId]);
  // One choice a model (工单 #226), its efforts in the effort control beside it.
  const choices = dshModelChoices(options?.models ?? []);
  const runs = options?.currentModel;
  const current = dshModelValue(runs?.provider ?? "", runs?.model ?? "");
  const runsEffort = runs?.effort ?? "";
  const effort = effortPicked ?? runsEffort;
  const chosen = choices.find((c) => c.value === (model || current));
  const picked = dshPickedModel(choices, runs, model, effort);
  const effortOptions = [
    { value: "", label: t("composer.defaultEffort") },
    ...(chosen?.efforts ?? []).map((e) => ({ value: e, label: tf(`prepare.efforts.${e}`, { defaultValue: e }) })),
  ];
  const currentPerm = options?.currentPermission ?? "";
  const activePerm = permission || currentPerm;
  const isFullAccess = activePerm === "danger-full-access";
  const send = async () => {
    const files = attach.files;
    if (!takeover || (!text.trim() && files.length === 0) || busy || !b.ok) return;
    if (files.length > 0 && attach.blocked) return attach.add([]);
    reqId.current ||= newRequestId();
    setBusy(true);
    setError("");
    setNotice("");
    const act = ++acts.current;
    try {
      const r = await local.sendDSHMessage({
        machineId: entry.machineId,
        sessionId: s.sessionId,
        text,
        requestId: reqId.current,
        model: picked,
        permission: permission && permission !== options?.currentPermission ? permission : "",
        attachments: await attachmentsOf(files),
        steer: way === "steer",
      });
      const went = { requestId: r.requestId || reqId.current, text, files: files.length, steered: r.steered };
      reqId.current = "";
      setText("");
      attach.clear(files.map((f) => f.id));
      if (act === acts.current) setNotice(t(r.steered ? "dsh.steered" : running ? "dsh.queued" : "dsh.sent"));
      setBusy(false);
      sent(went);
    } catch (e) {
      if (!retryKeepsId(e)) reqId.current = "";
      setError(t("dsh.notSent", { reason: errorText(e) }));
      setBusy(false);
      failed(); // the plugin's state, as it is now, above the box
    }
  };
  const interrupt = () => {
    setError("");
    setNotice("");
    const act = ++acts.current;
    local.interruptDSHSession({ machineId: entry.machineId, sessionId: s.sessionId }).then(
      (r) => {
        if (act === acts.current) setNotice(t(r.interrupted ? "dsh.interrupted" : "dsh.notRunningHere"));
        sent();
      },
      (e) => setError(errorText(e)),
    );
  };
  const off = !takeover;
  const composerState: ComposerState = busy
    ? { kind: "sending" }
    : switchError || error
      ? { kind: "error", text: switchError || error }
      : notice
        ? { kind: "done", text: notice }
        : { kind: "idle" };
  return (
    <div className={`dsh-dock ${off ? "off" : ""}`}>
      {takeover && !b.ok && (
        <div className="dsh-bridge warn" role="status">
          <Icon name="alert" className="sm" />
          <div>
            {b.key === "silent" ? bridgeSilentText(bridge) : t(`dsh.bridge.${b.key}`)}
            {b.key === "incompatible" && b.detail && <span>{b.detail}</span>}
          </div>
        </div>
      )}
      {/* Running, but out of date (工单 #283): not called fine; the way to the new one beside it. */}
      {takeover && b.ok && b.outdated && (
        <div className="dsh-bridge warn" role="status">
          <Icon name="alert" className="sm" />
          <div>{bridge?.version && bridge.latestVersion ? t("dsh.bridge.outdated", { version: bridge.version, latest: bridge.latestVersion }) : t("dsh.bridge.outdatedBare")}</div>
        </div>
      )}
      {takeover && (b.key === "notInstalled" || b.key === "incompatible" || reinstall || installShown || (b.ok && b.outdated)) && (
        <Install machineId={entry.machineId} packagePath={bridge?.packagePath} install={bridge?.install} reinstall={reinstall} said={false} onPrepared={failed} />
      )}
      {asking && off && (
        <div className="dsh-confirm" role="dialog" aria-label={t("dsh.takeoverAsk")}>
          <div className="dsh-confirm-head">
            <b>{t("dsh.takeoverAsk")}</b>
            <WritesTo machineId={entry.machineId} />
          </div>
          <ul>
            <li>{t("dsh.takeoverNote1")}</li>
            <li>{t("dsh.takeoverNote2")}</li>
            <li>{t("dsh.takeoverNote3")}</li>
          </ul>
          <div className="dsh-confirm-acts">
            <button type="button" className="btn sm" onClick={cancel}>
              {t("dsh.cancel")}
            </button>
            <button type="button" className="btn sm primary" onClick={confirm}>
              {t("dsh.takeoverOn")}
            </button>
          </div>
        </div>
      )}
      {/* 运行条（统一稿 B）：接管时可以打断；只能排队的旧插件，说新消息排在这一轮之后；未接管只说状态。 */}
      {running && <RunBar text={t(takeover && !way ? "dsh.runBarQueued" : "dsh.runBar")} onStop={takeover ? interrupt : undefined} disabled={!b.ok} />}
      <ChatComposer
        value={text}
        onChange={(v) => ((reqId.current = ""), setText(v), error && setError(""), notice && setNotice(""))}
        onSend={() => void send()}
        attach={off ? undefined : attach}
        ariaLabel={t("dsh.message")}
        placeholder={off ? t("dsh.takeoverToSend") : t(running && !way ? "dsh.placeholderRunning" : "dsh.placeholder")}
        way={
          way ? (
            <SendWayChooser agent="DSH" ways={{ steer: true }} way={way} choose={(w) => ((reqId.current = ""), setWay(w))} />
          ) : running && queueNeed ? (
            <span className="sendway-hint">{t(queueNeed === "plugin" ? "dsh.queuePluginOld" : "dsh.queueMachineOld")}</span>
          ) : undefined
        }
        sendLabel={way ? ts(way === "steer" ? "way.sendSteer" : "way.sendQueue") : t("dsh.send")}
        state={composerState}
        disabled={off}
        // While it sends the box holds, keeping the focus (工单 #291 #44).
        readOnly={busy}
        canSend={b.ok}
        chips={
          <>
            <label className={`dsh-takeover-chip ${takeover ? "on" : ""}`} title={t("dsh.takeoverAsk")}>
              <Switch on={takeover} label={t("dsh.takeover")} set={ask} />
              <span>{t("dsh.takeover")}</span>
            </label>
            {takeover && options && options.models.length > 0 && (
              <Picker
                chip
                showLabel
                size="sm"
                leadIcon={<Icon name="sparkle" className="sm" />}
                className={model && model !== current ? "is-tuned" : ""}
                label={t("dsh.model")}
                value={model || current}
                placeholder={t("dsh.asItIs")}
                onChange={(v) => {
                  reqId.current = "";
                  setModel(v);
                  // Another model keeps the effort where it takes it, else its default (every agent's rule).
                  setEffort(dshEffortFor(choices.find((c) => c.value === (v || current)), effort));
                }}
                options={[...(!current ? [{ value: "", label: t("dsh.asItIs") }] : []), ...choices.map((c) => ({ value: c.value, label: c.label }))]}
              />
            )}
            {takeover && chosen && chosen.efforts.length > 0 && (
              <Picker
                chip
                showLabel
                size="sm"
                mark={effortMark(t, effort)}
                leadIcon={<Icon name="gauge" className="sm" />}
                className={effort !== runsEffort ? "is-tuned" : ""}
                label={t("composer.param.effort")}
                value={effort}
                options={effortOptions}
                onChange={(v) => ((reqId.current = ""), setEffort(v))}
              />
            )}
            {takeover && options && options.permissions.length > 0 && (
              <Picker
                chip
                showLabel
                size="sm"
                leadIcon={<Icon name="shield" className="sm" />}
                className={isFullAccess ? "is-caution" : permission && permission !== currentPerm ? "is-tuned" : ""}
                label={t("dsh.permission")}
                value={activePerm}
                placeholder={currentPerm ? modeLabel("deepseek", { id: currentPerm }) : t("dsh.asItIs")}
                onChange={(v) => ((reqId.current = ""), setPermission(v))}
                options={[
                  ...(!currentPerm ? [{ value: "", label: t("dsh.asItIs") }] : []),
                  ...options.permissions.map((x) => ({ value: x.id, label: modeLabel("deepseek", { id: x.id, name: x.name }), sub: x.description })),
                ]}
              />
            )}
          </>
        }
        telemetry={<WritesTo machineId={entry.machineId} />}
      />
    </div>
  );
}
