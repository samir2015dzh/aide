import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ConnectError } from "@connectrpc/connect";
import { ErrorReasonSchema } from "@aide/proto/local";
import { ToolRow } from "../dsh/ToolRow";
import { Icon } from "../icons";
import { ContextStrip, ReadOnlyFoot, SessionHead } from "../SessionHead";
import { Composer as ChatComposer, type ComposerState } from "../bots/Composer";
import { AgentText, TimeLine, UserBubble } from "../session/Chat";
import { ToBottomStick, useFollowEnd } from "../session/FollowEnd";
import { followRows } from "../session/followEndLogic";
import { ReadRows, turnShows } from "../session/ReadRows";
import { readRows, type ReadRow } from "../session/readOnlyRows";
import { useTranslation } from "react-i18next";
import { agoText, dateOf, lostLine, modelTitle, projectIdFromFolder, transcript } from "@aide/core";
import type { ClaudeSessionEntry } from "@aide/proto/local";
import { EventView, type SessionEvent } from "@aide/proto/session";
import { local } from "../api";
import { errorText, useNow, useStore } from "../store";
import { withEarlier, withLater } from "../eventPages";
import "../dsh/dsh.css";

// The Claude Code sessions the Claude desktop app lists on the owner's machines, which Aide did not start
// (docs/claude-sessions.md), listed on Claude Code's bot page (工单 #76, bots/OwnSessions.tsx) by title and
// last activity, with the GitHub repository a session works in when its folder's own origin says so; here
// what Claude Code wrote of each. Read only. A machine that can't be reached keeps its sessions as last
// read, lost.

const pageSize = 200;

/** A Claude session's state in the app's word after its last turn; lost: that word as last known (docs/session-states.md). */
function useClaudeState(): (e: ClaudeSessionEntry) => string {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const statusText = (status: string) => (status === "completed" ? t("claude.completed") : status === "blocked" ? t("claude.blocked") : status ? status : "");
  return (e) => {
    const s = e.session!;
    const read = dateOf(e.readAt);
    return e.lost ? lostLine(statusText(s.status) || t("dsh.unknown"), read ? now.getTime() - read.getTime() : 0) : statusText(s.status);
  };
}

/** A Claude session's line: the app's word after its last turn (lost: as last known), when, the folder or repository. */
export function useClaudeLine(): (e: ClaudeSessionEntry, withTime: boolean) => string {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const state = useClaudeState();
  return (e, withTime) => {
    const s = e.session!;
    const at = dateOf(s.lastActivityAt);
    return [state(e), withTime && at ? agoText(at, now) : "", s.repo || baseName(s.cwd), s.archived ? t("dsh.archived") : ""].filter(Boolean).join(" · ");
  };
}

/**
 * The dot of a Claude session's state, in the one palette (统一稿 B): waiting on the owner (blocked) orange, its turn
 * done green, nothing to read grey, lost a ring.
 */
export const claudeDot = (e: ClaudeSessionEntry) =>
  e.lost ? "lost" : e.session!.status === "blocked" ? "waiting" : e.session!.status === "completed" ? "idle" : "ended";

function baseName(p: string): string {
  const parts = p.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

/** What Claude Code wrote of one session, newest page first; earlier pages on request. Lost: what was last read only. */
export function ClaudeTranscript({ entry, line, onBack }: { entry: ClaudeSessionEntry; line: string; onBack?: () => void }) {
  const { t } = useTranslation("common");
  const s = entry.session!;
  const [events, setEvents] = useState<SessionEvent[]>([]);
  const [more, setMore] = useState(false);
  const [error, setError] = useState(s.error);
  const [read, setRead] = useState(false);
  const scrollRef = useRef<HTMLDivElement>(null);
  // The scroller as an element too, for the rows' window (ReadRows).
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const scrollTo = useCallback((el: HTMLDivElement | null) => {
    scrollRef.current = el;
    setScroller(el);
  }, []);
  // first: the first event held when it was taken; the place is kept once an earlier page went before it.
  const prependSnap = useRef<{ height: number; top: number; first: bigint } | null>(null);
  const page = useCallback(
    (beforeSeq: bigint) =>
      local.readClaudeSession({ machineId: entry.machineId, sessionId: s.sessionId, beforeSeq, limit: pageSize, view: EventView.FULL }).then(
        (r) => {
          // An earlier page goes in once, before what is held (工单 #291 #15).
          if (beforeSeq === 0n) prependSnap.current = null;
          setEvents((old) => (beforeSeq > 0n ? withEarlier(old, r.events, beforeSeq) : r.events));
          setMore(r.hasMoreBefore);
          setError(r.session?.error ?? "");
          setRead(true);
        },
        (e) => {
          prependSnap.current = null;
          setError(errorText(e));
          setRead(true);
        },
      ),
    [entry.machineId, s.sessionId],
  );
  // Once read, what Claude Code wrote since is read after the last event it showed, not the last page again: a
  // transcript only grows (工单 #246, as claude-agent-acp's _session/read follows one from a cursor).
  const lastSeq = useRef(0n);
  lastSeq.current = events.length ? events[events.length - 1].seq : 0n;
  const readOn = useCallback(
    (afterSeq: bigint) =>
      local.readClaudeSession({ machineId: entry.machineId, sessionId: s.sessionId, afterSeq, limit: pageSize, view: EventView.FULL }).then(
        (r) => {
          if (r.hasMoreAfter) return page(0n); // more came than a page: its last page, as when opened
          if (r.events.length) setEvents((old) => withLater(old, r.events));
          setError(r.session?.error ?? "");
        },
        (e) => setError(errorText(e)),
      ),
    [entry.machineId, s.sessionId, page],
  );
  useEffect(() => {
    if (entry.lost) return;
    if (lastSeq.current > 0n) void readOn(lastSeq.current);
    else void page(0n);
  }, [page, readOn, entry.lost, s.lastActivityAt?.seconds]);
  // Worked out again only as events come, not as the time labels move every 30 s (工单 #291 #31).
  const items = useMemo(() => transcript(events, false), [events]);
  // Rows that draw nothing left out (an empty row would still take a gap).
  const rows = useMemo(() => readRows(items).filter((r) => claudeDraws.has(r.kind) && turnShows(r)), [items]);
  // At the end it follows what comes in; read above, it stays, and the way back counts what came (工单 #241).
  const follow = useFollowEnd(scrollRef, useMemo(() => followRows(items), [items]));
  const atEnd = follow.atEnd;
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
    // What is written can grow after it came (fonts, formulas, diagrams): the end stays in view while at it.
    if (el.firstElementChild) ro.observe(el.firstElementChild);
    ro.observe(el);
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
    void page(events[0].seq).finally(() => ((earlierRef.current = false), setEarlier(false)));
  };
  const state = useClaudeState()(entry);
  const headLine = [state, s.model ? modelTitle(s.model) : "", s.repo || baseName(s.cwd)].filter(Boolean).join(" · ");
  const fullMeta = [line, s.model, s.cwd].filter(Boolean).join(" · ");
  // Going on with it in Aide (工单 #181), from the read-only line at its foot (统一稿 B).
  const [goOn, setGoOn] = useState(false);
  const canGoOn = !entry.lost && !s.error && !s.continuedIn;
  return (
    <>
      <SessionHead
        className="conv-head dsh-head"
        agent="claude"
        dot={<i className={`dsh-dot ${claudeDot(entry)}`} role="img" aria-label={state || t("dsh.unknown")} />}
        title={s.title || s.sessionId}
        line={headLine}
        lineTitle={fullMeta}
        machineId={entry.machineId}
        back={onBack && { to: t("own.back"), onClick: onBack }}
      />
      <ContextStrip path={s.cwd} tag={t("readOnly.tag")} />
      <div className="dsh-scroll" ref={scrollTo}>
        <div className="dsh-col" role="log" aria-label={s.title || s.sessionId}>
          {/* Where an agent's message to it goes, once this machine's aide hooks reported it (docs/agent-messages.md §15.4). */}
          <div className={`own-meta-note ${s.address ? "mono sel-text" : ""}`}>
            <Icon name="mail" className="sm" />
            <span>{s.address ? t("claude.address", { address: s.address }) : t("claude.noAddress")}</span>
          </div>
          {!entry.lost && !s.error && s.continuedIn && <ContinuedIn entry={entry} />}
          {entry.lost ? (
            <p className="dsh-empty">{t("dsh.lostNote", { name: entry.machineName || entry.machineId })}</p>
          ) : (
            <>
              {error && <p className="dsh-msg end err">{error}</p>}
              {more && (
                <button type="button" className="btn sm dsh-earlier" onClick={loadEarlier} disabled={earlier} aria-busy={earlier}>
                  {t("dsh.earlier")}
                </button>
              )}
              {/* Only the rows near what is in sight drawn (工单 #291 #31). */}
              <ReadRows scroller={scroller} rows={rows} row={claudeRow} />
              {read && items.length === 0 && !error && <p className="dsh-empty">{t("dsh.empty")}</p>}
            </>
          )}
        </div>
        <ToBottomStick follow={follow} />
      </div>
      {canGoOn && goOn ? (
        <ContinueInAide entry={entry} />
      ) : (
        <ReadOnlyFoot text={t("readOnly.claude")}>
          {canGoOn && (
            <button type="button" className="link" onClick={() => setGoOn(true)}>
              {t("claude.continueOpen")}
            </button>
          )}
        </ReadOnlyFoot>
      )}
    </>
  );
}

/** The kinds of row this page draws. */
const claudeDraws = new Set(["turn", "user", "agent", "tool"]);

/** A row of what Claude Code wrote, as it draws. */
function claudeRow({ it, previous, end }: ReadRow) {
  switch (it.kind) {
    case "turn":
      return <TimeLine at={it.at} previous={previous} />;
    case "user":
      return (
        <div className="dsh-msg user">
          <UserBubble text={it.text} at={it.at} />
        </div>
      );
    case "agent":
      return <AgentText text={it.text} end={end} at={it.at} seq={it.seq} />;
    case "tool":
      return <ToolRow call={it.call} result={it.result} />;
    default:
      return null;
  }
}

/** Gone on with in Aide already (工单 #181): this is its whole conversation; the session there goes on from then. */
function ContinuedIn({ entry }: { entry: ClaudeSessionEntry }) {
  const { t } = useTranslation("common");
  const st = useStore();
  return (
    <section className="claude-go-on claude-continued" aria-label={t("claude.continueTitle")}>
      <p className="dsh-note">{t("claude.continuedNote")}</p>
      <div className="claude-go-on-acts">
        <button type="button" className="btn sm primary" onClick={() => st.set({ selection: { kind: "session", id: entry.session!.continuedIn } })}>
          {t("claude.continuedOpen")}
        </button>
      </div>
    </section>
  );
}

/**
 * Going on with it in Aide (工单 #181): the owner's message starts a session of Aide's that resumes this conversation —
 * Claude Code's own, in its own folder — and opens it. A folder no project holds is said so, with the way on: add it as
 * a project, then go on.
 */
function ContinueInAide({ entry }: { entry: ClaudeSessionEntry }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const s = entry.session!;
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{ text: string; folder?: string }>();
  const [key, setKey] = useState(() => crypto.randomUUID());
  // Opened from the read-only line: where to write, at once.
  const ref = useRef<HTMLElement>(null);
  useEffect(() => ref.current?.querySelector<HTMLElement>("textarea")?.focus(), []);
  const go = async (addFolder?: string) => {
    if (!text.trim() || busy) return;
    setBusy(true);
    setError(undefined);
    try {
      // A folder that is a project already takes Claude too, server side (工单 #297): it goes on in the project it is.
      let projectId = "";
      if (addFolder) {
        const taken = new Set(st.projects.filter((p) => p.machineId === entry.machineId).map((p) => p.projectId));
        projectId = (await local.addProject({ machineId: entry.machineId, projectId: projectIdFromFolder(baseName(addFolder), taken), path: addFolder, agents: ["claude"] })).projectId;
      }
      const res = await local.continueClaudeSession({ machineId: entry.machineId, sessionId: s.sessionId, prompt: text, idempotencyKey: key, projectId });
      setText("");
      setKey(crypto.randomUUID());
      if (res.session) st.set({ selection: { kind: "session", id: res.session.sessionId } });
    } catch (e) {
      const r = e instanceof ConnectError ? e.findDetails(ErrorReasonSchema)[0] : undefined;
      setError({ text: errorText(e), folder: r?.reason === "claude_no_project" ? r.args.folder : undefined });
    } finally {
      setBusy(false);
    }
  };
  const composerState: ComposerState = busy
    ? { kind: "sending" }
    : error
      ? {
          kind: "error",
          text: error.text,
          retry: error.folder ? () => void go(error.folder) : undefined,
          retryLabel: error.folder ? t("claude.continueAddProject") : undefined,
        }
      : { kind: "idle" };
  return (
    <section className="dsh-dock" aria-label={t("claude.continueTitle")} ref={ref}>
      <ChatComposer
        value={text}
        onChange={(v) => (setText(v), error && setError(undefined))}
        onSend={() => void go()}
        ariaLabel={t("claude.continueTitle")}
        placeholder={t("claude.continuePlaceholder")}
        sendLabel={busy ? t("claude.continueSending") : t("claude.continueSend")}
        state={composerState}
        // While it sends the box holds, keeping the focus (工单 #291 #44).
        readOnly={busy}
        why={{ text: t("claude.continueNote", { folder: s.cwd }), tone: "quiet" }}
      />
    </section>
  );
}
