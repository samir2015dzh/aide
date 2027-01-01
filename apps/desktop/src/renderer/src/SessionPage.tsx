import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AntigravitySessionStats, Session } from "@aide/proto/session";
import { SessionStatus } from "@aide/proto/session";
import {
  backgroundState, backgroundTip, backgroundTipNote, backgroundWaiting, unfinishedLine, unfinishedNote, unfinishedShown, unfinishedTitle, codingAgentShort, displayTitle, isFailed, modelTitle, openedNews, statusTitle,
} from "@aide/core";
import { AgySessionStatsPanel } from "./agy/AgySessions";
import { local } from "./api";
import { PopMenu, StatusDot, useFocusTrap, useLeaving, type MenuEntry } from "./components";
import { Icon } from "./icons";
import { ReadOnlyTag, SessionHead } from "./SessionHead";
import { continuable, pickMachine } from "./ContinueOn";
import { laterEntry } from "./Later";
import { layoutOf, setCard, sideFits } from "./layout";
import { keys, ownKeys } from "./platform";
import { errorText, useStore } from "./store";
import { Changes, OpenInChanges, type ChangesFocus } from "./session/Changes";
import { Chat } from "./session/Chat";
import { useSessionEvents } from "./session/events";
import { Inspector } from "./session/Inspector";
import { noteRead } from "./session/newLine";
import { NextPendingButton } from "./session/NextPending";
import { openSide } from "./session/openSide";
import { latestMessage, MiniAssistantPopover, QuotaBadge, restartSessionEngine, SessionTodos } from "./session/SessionExtras";
import { SessionList } from "./session/SessionList";
import { SideChat } from "./session/SideChat";

// A session: its conversation, the bottom control area while a turn is
// live, and beside it the sessions to switch to (工单 #90); its settings
// are a click away, in a menu from the toolbar.
export function SessionPage({ s, listed = false }: { s: Session; listed?: boolean }) {
  const { t } = useTranslation("session");
  const { t: tc } = useTranslation("common");
  const st = useStore();
  // failed: why its events could not be read, said with a retry in place of a wait without end (工单 #291 #21).
  // drafting/live: the reply being written, read by what shows it, so the page does not draw again with each word (工单 #291 #26).
  const { events, drafting, live, failed, earlier } = useSessionEvents(s.sessionId, s.progress?.lastEventSeq ?? 0n);
  // Tells the app's notifications this session is in front: none about it while so, and what was posted goes (工单 #291 #42).
  useEffect(() => {
    window.aide?.sessionOpen?.(s.sessionId);
    return () => window.aide?.sessionOpen?.("");
  }, [s.sessionId]);
  // The card keeps the conversation clear of it when there is room beside it; over the conversation (no room) it leaves it be.
  // With the task column beside it (listed), the sessions to switch to are there: not listed again on the right (工单 #193).
  const { card } = layoutOf(st, { listed });
  const info = !listed && card !== "hidden";
  const [settings, setSettings] = useState(false);
  // The session's changes, over its conversation while asked for (工单 #188); another session opens on its conversation.
  const [changesOf, setChangesOf] = useState("");
  const [statsOf, setStatsOf] = useState("");
  // The session's todos, in the right column instead of its sessions (工单 #270).
  const [todosOf, setTodosOf] = useState("");
  // Its side chat, there too, whether or not the column shows otherwise.
  const [sideOf, setSideOf] = useState("");
  // The 更多 menu, under its button while open (统一稿 A: the app's one menu, PopMenu).
  const [more, setMore] = useState<{ anchor: HTMLElement; keyboard: boolean } | null>(null);
  const moreOpen = more !== null;
  const moreRef = useRef<HTMLButtonElement>(null);
  const [restarting, setRestarting] = useState(false);
  const dmainRef = useRef<HTMLDivElement>(null);
  // The file a deliverable's tag asked the changes to show (工单 #248).
  const [focus, setFocus] = useState<ChangesFocus>();
  const openInChanges = useCallback(
    (path: string, turn?: number) => {
      setStatsOf("");
      setTodosOf("");
      setChangesOf(s.sessionId);
      setFocus((f) => ({ path, turn, n: (f?.n ?? 0) + 1 }));
    },
    [s.sessionId],
  );
  const changes = changesOf === s.sessionId;
  const showStats = statsOf === s.sessionId;
  const showTodos = todosOf === s.sessionId;
  const archived = s.status === SessionStatus.ARCHIVED;
  const agent = st.machines.find((m) => m.machineId === s.machineId)?.status?.agents.find((x) => x.name === s.agent);
  const canSide = !!agent?.capabilities?.sideChat && !archived;
  const showSide = canSide && sideOf === s.sessionId;
  const toggleSide = () => {
    if (!canSide) return st.show(t("side.unavailable"));
    setTodosOf("");
    setSideOf(showSide ? "" : s.sessionId);
  };
  const listing = info && !showSide;
  const side = useRef(toggleSide);
  side.current = toggleSide;
  useEffect(() => {
    openSide.toggle = () => side.current();
    return () => void (openSide.toggle = undefined);
  }, []);
  // The right column: the side chat or the todos when open, else the sessions to switch to; docked beside the conversation when there is room.
  const docked = showSide ? sideFits(st, listed) : (showTodos || info) && card === "docked";
  const files = s.progress?.diffStat?.filesChanged ?? 0;
  const settingsAnim = useLeaving(settings ? true : null);
  const front = useInFront();
  useMarkSeen(s, front);
  const last = events.at(-1)?.seq;
  useEffect(() => {
    if (front && last !== undefined) noteRead(s.sessionId, last);
  }, [s.sessionId, front, last]);
  const onRestart = async () => {
    if (restarting) return;
    setRestarting(true);
    try {
      await restartSessionEngine(st, s);
    } finally {
      setRestarting(false);
    }
  };
  const openChanges = () => {
    setStatsOf("");
    setTodosOf("");
    setFocus(undefined);
    setChangesOf(changes ? "" : s.sessionId);
  };
  // Another menu in the place of 更多's.
  const underMore = () => {
    const back = moreRef.current!;
    const r = back.getBoundingClientRect();
    return { x: r.right, y: r.bottom + 4, align: "right" as const, key: true, back };
  };
  const later = laterEntry(st, s, underMore);
  const moreItems: MenuEntry[] = [
    {
      id: "todos",
      icon: "checklist",
      label: t("extras.todosTitle"),
      run: () => {
        setChangesOf("");
        setStatsOf("");
        setSideOf("");
        // Opened, the right column shows it: docked as drawn when it was not shown (工单 #270).
        if (!showTodos && card === "hidden") setCard(st, true, listed);
        setTodosOf(showTodos ? "" : s.sessionId);
      },
    },
    // Continue On (工单 #250): the machines it can go on on, in a menu in this one's place.
    ...(continuable(st, s)
      ? [{ id: "continue", icon: "devices", label: t("page.continueOn"), run: () => pickMachine(s, underMore()) }]
      : []),
    ...(later ? [{ id: later.id, icon: "clock", label: later.label, run: later.run }] : []),
    { id: "restart", icon: "retry", label: t("extras.restartTitle"), disabled: restarting, run: () => void onRestart() },
    { id: "forward", icon: "reply", label: t("extras.forwardTitle"), run: () => st.set({ sheet: { kind: "forward", s, ...latestMessage(events) } }) },
    { id: "handoff", icon: "branch", label: t("extras.handoffTitle"), run: () => st.set({ sheet: { kind: "handoff", s } }) },
    { id: "schedule", icon: "clock", label: t("extras.scheduleTitle"), run: () => st.set({ sheet: { kind: "schedule", s } }) },
  ];
  const agentModels = agent?.models;
  const project = st.projects.find((p) => p.machineId === s.machineId && p.projectId === s.projectId);
  // Waiting between turns on work its agent left running in the background (工单 #276): 「空闲 · 后台等待 1 项」.
  const background = backgroundWaiting(s);
  const stateWord =
    isFailed(s) && s.status !== SessionStatus.CRASHED ? tc("status.failed") : background.length > 0 && s.status === SessionStatus.IDLE ? backgroundState(background.length) : statusTitle(s.status);
  const line = [stateWord, s.createdBy !== "owner" && s.model ? modelTitle(s.model, agentModels) : "", s.projectId].filter(Boolean).join(" · ");
  return (
    <>
      <div className="ctool drag">
        {/* 会话顶栏（统一稿 B）：头像带状态角点、标题、「状态 · 模型 · 项目」、机器标签；右侧只放 32px 纯图标按钮（统一稿 A），
            顺序固定：下一个待处理（工单 #295）→ 面板开关（改动 / 统计）→ 设置 → 更多 → 侧栏；在…上继续收在「更多」里。
            Its empty parts move the window, as the title bar above does (审计 B); its buttons stay buttons (.drag button). */}
        <SessionHead
          className="ctitle-wrap"
          agent={s.agent}
          dot={<StatusDot s={s} />}
          title={displayTitle(s)}
          line={line}
          lineTitle={[line, codingAgentShort(s.agent)].join(" · ")}
          path={project?.path}
          tag={archived && <ReadOnlyTag />}
          machineId={s.machineId}
        >
          <QuotaBadge s={s} />
        </SessionHead>
        <NextPendingButton s={s} />
        <button
          className={`tb ${changes ? "on" : ""}`}
          title={t(changes ? "page.hideChanges" : "page.showChanges")}
          aria-label={files > 0 ? t("page.changesN", { count: files }) : t("page.changes")}
          aria-pressed={changes}
          onClick={openChanges}
        >
          <Icon name="diff" />
          {files > 0 && <span className="tb-badge" aria-hidden="true">{files}</span>}
        </button>
        {s.agent === "antigravity" && (
          <button
            className={`tb ${showStats ? "on" : ""}`}
            data-testid="session-stats-btn"
            title={t(showStats ? "page.hideStats" : "page.showStats")}
            aria-label={t("page.stats")}
            aria-pressed={showStats}
            onClick={() => {
              setChangesOf("");
              setTodosOf("");
              setStatsOf(showStats ? "" : s.sessionId);
            }}
          >
            <Icon name="pulse" />
          </button>
        )}
        {canSide && (
          <button
            className={`tb ${showSide ? "on" : ""}`}
            title={showSide ? t("side.close") : t("side.open", { keys: keys("CmdOrCtrl+J") })}
            aria-label={t("side.title")}
            aria-pressed={showSide}
            onClick={toggleSide}
          >
            <Icon name="bubble" />
          </button>
        )}
        {/* The session's settings, in a menu (工单 #90): open only when asked for. */}
        <button
          className={`tb ${settings ? "on" : ""}`}
          title={t("page.settings")}
          aria-label={t("page.settings")}
          aria-haspopup="dialog"
          aria-expanded={settings}
          data-settings-toggle
          onClick={() => setSettings(!settings)}
        >
          <Icon name="gear" />
        </button>
        <button
          ref={moreRef}
          className={`tb ${moreOpen || showTodos ? "on" : ""}`}
          title={t("inspector.more")}
          aria-label={t("inspector.more")}
          aria-haspopup="menu"
          aria-expanded={moreOpen}
          onClick={(e) => setMore(more ? null : { anchor: e.currentTarget, keyboard: e.detail === 0 })}
        >
          <Icon name="more" />
        </button>
        {/* A toolbar button as the sidebar's toggle is, highlighted while the list shows. */}
        {!listed && <button
          className={`tb ${listing ? "on" : ""}`}
          title={t(listing ? "page.hideInfo" : "page.showInfo", { keys: keys(ownKeys.toggleInspector) })}
          aria-label={t("page.info")}
          aria-pressed={listing}
          onClick={() => {
            if (listing) setTodosOf("");
            setSideOf("");
            setCard(st, !listing, listed);
          }}
        >
          <Icon name="sidebar" className="flip" />
        </button>}
        {more && <PopMenu label={t("inspector.more")} items={moreItems} anchor={more.anchor} keyboard={more.keyboard} align="right" onClose={() => setMore(null)} />}
      </div>
      {background.length > 0 && <BackgroundTip tasks={background} />}
      <UnfinishedTip s={s} />
      <div className={`dwrap ${docked ? "dock" : ""}`}>
        <div className="dmain" ref={dmainRef} style={{ position: "relative" }}>
          <OpenInChanges.Provider value={openInChanges}>
            <Chat key={s.sessionId} s={s} events={events} drafting={drafting} live={live} failed={failed} earlier={earlier} covered={changes || showStats} />
          </OpenInChanges.Provider>
          <MiniAssistantPopover key={`mini:${s.sessionId}`} s={s} containerRef={dmainRef} />
          {changes && <Changes key={s.sessionId} s={s} focus={focus} />}
          {showStats && <SessionStatsOverlay key={s.sessionId} s={s} onClose={() => setStatsOf("")} />}
        </div>
        {showSide ? <SideChat key={s.sessionId} s={s} onClose={() => setSideOf("")} /> : showTodos ? <SessionTodos key={s.sessionId} s={s} onClose={() => setTodosOf("")} /> : info && <SessionList s={s} />}
        {settingsAnim.shown && <SettingsMenu s={s} leaving={settingsAnim.leaving} onClose={() => setSettings(false)} />}
      </div>
    </>
  );
}

/** Under the header while the session waits on work its agent left running in the background (工单 #276). */
function BackgroundTip({ tasks }: { tasks: string[] }) {
  return (
    <div className="bgtip" role="note">
      <Icon name="clock" />
      <div className="bgtip-t">
        <b>{backgroundTip(tasks)}</b>
        <span>{backgroundTipNote()}</span>
      </div>
    </div>
  );
}

/**
 * Under the header when its last turn ended without its work done (工单 #277): why, and what to do. In the caution's
 * tint, so it never looks like a turn done.
 */
function UnfinishedTip({ s }: { s: Session }) {
  const why = unfinishedShown(s);
  if (why.length === 0) return null;
  return (
    <div className="uftip" role="note">
      <Icon name="warn" />
      <div className="uftip-t">
        <b>{unfinishedTitle()}</b>
        {why.map((r, i) => (
          <span key={i}>{unfinishedLine(r)}</span>
        ))}
        <span className="uftip-n">{unfinishedNote()}</span>
      </div>
    </div>
  );
}

function SessionStatsOverlay({ s, onClose }: { s: Session; onClose: () => void }) {
  const { t } = useTranslation("session");
  const [stats, setStats] = useState<AntigravitySessionStats>();
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState("");
  const reqId = useRef(0);
  const mounted = useRef(true);
  const first = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const load = useCallback(() => {
    const id = ++reqId.current;
    setLoading(true);
    setErr("");
    local
      .getSessionStats({ sessionId: s.sessionId })
      .then(
        (res) => {
          if (!mounted.current || id !== reqId.current) return;
          setStats(res);
          setLoading(false);
        },
        (e) => {
          if (!mounted.current || id !== reqId.current) return;
          setErr(errorText(e));
          setLoading(false);
        },
      );
  }, [s.sessionId]);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      load();
      return;
    }
    const timer = setTimeout(load, 250);
    return () => clearTimeout(timer);
  }, [load, s.progress?.turnCount, s.progress?.lastEventSeq]);
  return (
    <div className="agy-stats-overlay" role="region" aria-label={t("page.stats")}>
      <div className="agy-stats-overlay-bar">
        <button type="button" className="btn sm" onClick={load} disabled={loading}>
          <Icon name="retry" className="sm" />
          {t(loading ? "pr.refreshing" : "pr.refresh")}
        </button>
        <button type="button" className="btn sm" onClick={onClose}>
          {t("page.hideStats")}
        </button>
      </div>
      {err && <p className="dsh-msg end err">{err}</p>}
      {stats && <AgySessionStatsPanel stats={stats} defaultOpen />}
    </div>
  );
}

/**
 * The session's settings (工单 #90: every one the info panel had — who started it, which agent runs it, its machine
 * and that machine's settings, its project and branch with what they offer, the model and effort, its review), over
 * the conversation's top right until put away: Esc, a click outside, or the toolbar's button again.
 */
function SettingsMenu({ s, leaving, onClose }: { s: Session; leaving: boolean; onClose: () => void }) {
  const { t } = useTranslation("session");
  const ref = useRef<HTMLDivElement>(null);
  useFocusTrap(ref, !leaving); // 工单 #291 #48
  useEffect(() => {
    if (leaving) return;
    const outside = (e: MouseEvent) => {
      const el = e.target as Element;
      // Its own menus (the project's, the branch's) open over the window, outside it.
      if (!ref.current?.contains(el) && !el.closest?.("[data-settings-toggle], [role=menu]")) onClose();
    };
    const esc = (e: KeyboardEvent) => e.key === "Escape" && !e.defaultPrevented && onClose();
    document.addEventListener("mousedown", outside);
    document.addEventListener("keydown", esc);
    return () => {
      document.removeEventListener("mousedown", outside);
      document.removeEventListener("keydown", esc);
    };
  }, [leaving, onClose]);
  return (
    <div className={`insp-pop ${leaving ? "leaving" : ""}`} inert={leaving} role="dialog" aria-label={t("page.settings")} tabIndex={-1} ref={ref}>
      <Inspector s={s} />
    </div>
  );
}

/** Whether the window is in front of the owner: shown, and focused. */
function useInFront(): boolean {
  const now = () => document.visibilityState === "visible" && document.hasFocus();
  const [front, setFront] = useState(now);
  useEffect(() => {
    const look = () => setFront(now());
    window.addEventListener("focus", look);
    window.addEventListener("blur", look);
    document.addEventListener("visibilitychange", look);
    return () => {
      window.removeEventListener("focus", look);
      window.removeEventListener("blur", look);
      document.removeEventListener("visibilitychange", look);
    };
  }, []);
  return front;
}

/**
 * The session's page in front of the owner tells its machine what the owner has now seen (docs/session-states.md
 * §7): a finished turn leaves "new results", a question is the owner's own, on every device.
 */
function useMarkSeen(s: Session, front: boolean) {
  const { noteSession } = useStore();
  const news = openedNews(s);
  useEffect(() => {
    // What the machine answers is taken in at once (工单 #285): the page and the lists say it is seen without waiting
    // for the watch, and a mark the machine had already (nothing new written, so nothing pushed) still clears here.
    if (front && news !== "")
      local
        .markSessionSeen({ sessionId: s.sessionId, opened: true })
        .then((r) => r.session && noteSession(r.session))
        .catch(() => {});
  }, [s.sessionId, news, front, noteSession]);
}
