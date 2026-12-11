import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AntigravitySessionStats, Session } from "@aide/proto/session";
import { codingAgentShort, displayTitle, openedNews } from "@aide/core";
import { AgentLogo } from "@aide/ui";
import { AgySessionStatsPanel } from "./agy/AgySessions";
import { local } from "./api";
import { useLeaving } from "./components";
import { Icon } from "./icons";
import { MachineTag } from "./MachineTag";
import { continuable, pickMachine } from "./ContinueOn";
import { layoutOf, setCard } from "./layout";
import { keys, ownKeys } from "./platform";
import { errorText, useStore } from "./store";
import { Changes, OpenInChanges, type ChangesFocus } from "./session/Changes";
import { Chat } from "./session/Chat";
import { useSessionEvents } from "./session/events";
import { Inspector } from "./session/Inspector";
import { latestMessage, MiniAssistantPopover, QuotaBadge, restartSessionEngine, SessionTodos } from "./session/SessionExtras";
import { SessionList } from "./session/SessionList";
import "./session/markdown/markdown.css";
import "./session/session.css";

// A session: its conversation, the bottom control area while a turn is
// live, and beside it the sessions to switch to (工单 #90); its settings
// are a click away, in a menu from the toolbar.
export function SessionPage({ s, listed = false }: { s: Session; listed?: boolean }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const { events, draft } = useSessionEvents(s.sessionId, s.progress?.lastEventSeq ?? 0n);
  // The card keeps the conversation clear of it when there is room beside it; over the conversation (no room) it leaves it be.
  // With the task column beside it (listed), the sessions to switch to are there: not listed again on the right (工单 #193).
  const { card } = layoutOf({ ...st, listed });
  const info = !listed && card !== "hidden";
  const [settings, setSettings] = useState(false);
  // The session's changes, over its conversation while asked for (工单 #188); another session opens on its conversation.
  const [changesOf, setChangesOf] = useState("");
  const [statsOf, setStatsOf] = useState("");
  // The session's todos, in the right column instead of its sessions (工单 #270).
  const [todosOf, setTodosOf] = useState("");
  const [moreOpen, setMoreOpen] = useState(false);
  const [restarting, setRestarting] = useState(false);
  const dmainRef = useRef<HTMLDivElement>(null);
  const moreRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!moreOpen) return;
    const onDown = (e: MouseEvent) => {
      const el = e.target as Element;
      if (!moreRef.current?.contains(el) && !el.closest?.("[data-more-toggle]")) setMoreOpen(false);
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setMoreOpen(false);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [moreOpen]);
  // The file a deliverable's tag asked the changes to show (工单 #248).
  const [focus, setFocus] = useState<ChangesFocus>();
  const openInChanges = useCallback(
    (path: string) => {
      setStatsOf("");
      setTodosOf("");
      setChangesOf(s.sessionId);
      setFocus((f) => ({ path, n: (f?.n ?? 0) + 1 }));
    },
    [s.sessionId],
  );
  const changes = changesOf === s.sessionId;
  const showStats = statsOf === s.sessionId;
  const showTodos = todosOf === s.sessionId;
  // The right column: the todos when open, else the sessions to switch to; docked beside the conversation when there is room.
  const docked = (showTodos || info) && card === "docked";
  const files = s.progress?.diffStat?.filesChanged ?? 0;
  const settingsAnim = useLeaving(settings ? true : null);
  useMarkSeen(s);
  const onRestart = async () => {
    if (restarting) return;
    setRestarting(true);
    try {
      await restartSessionEngine(st, s);
    } finally {
      setRestarting(false);
    }
  };
  return (
    <>
      <div className="ctool drag">
        {/* 会话顶栏（#134 补充二）：承载 agent 标识、会话标题、项目与机器上下文，右侧按钮贴齐右缘。
            Its empty parts move the window, as the title bar above does (审计 B); its buttons stay buttons (.drag button). */}
        <div className="ctitle-wrap">
          <AgentLogo agent={s.agent} size={18} />
          <div className="ctitle">
            <h2>{displayTitle(s)}</h2>
          </div>
          <span className="ctool-meta">
            {codingAgentShort(s.agent)}
            {s.projectId ? ` · ${s.projectId}` : ""}
          </span>
          <MachineTag machineId={s.machineId} />
          <QuotaBadge s={s} />
        </div>
        {s.agent === "antigravity" && (
          <button
            className={`tb chg-tb ${showStats ? "on" : ""}`}
            data-testid="session-stats-btn"
            title={t(showStats ? "page.hideStats" : "page.showStats")}
            aria-pressed={showStats}
            onClick={() => {
              setChangesOf("");
              setTodosOf("");
              setStatsOf(showStats ? "" : s.sessionId);
            }}
          >
            <Icon name="pulse" />
            {t("page.stats")}
          </button>
        )}
        <button
          className={`tb chg-tb ${changes ? "on" : ""}`}
          title={t(changes ? "page.hideChanges" : "page.showChanges")}
          aria-pressed={changes}
          onClick={() => {
            setStatsOf("");
            setTodosOf("");
            setFocus(undefined);
            setChangesOf(changes ? "" : s.sessionId);
          }}
        >
          <Icon name="diff" />
          {t("page.changes")}
          {files > 0 && <span className="chg-tb-n">{files}</span>}
        </button>
        <button
          className={`tb ${moreOpen || showTodos ? "on" : ""}`}
          title={t("inspector.more")}
          aria-label={t("inspector.more")}
          aria-haspopup="menu"
          aria-expanded={moreOpen}
          data-more-toggle
          onClick={() => setMoreOpen((v) => !v)}
        >
          <Icon name="more" />
        </button>
        {/* Continue On (工单 #250): the machines it can go on on, in a menu under the button. */}
        {continuable(st, s) && (
          <button
            className="tb"
            title={t("page.continueOn")}
            aria-label={t("page.continueOn")}
            aria-haspopup="menu"
            onClick={(e) => {
              const r = e.currentTarget.getBoundingClientRect();
              pickMachine(s, { x: r.right, y: r.bottom + 4, align: "right", key: e.detail === 0 });
            }}
          >
            <Icon name="devices" />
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
        {/* A toolbar button as the sidebar's toggle is, highlighted while the list shows. */}
        {!listed && <button
          className={`tb ${info ? "on" : ""}`}
          title={t(info ? "page.hideInfo" : "page.showInfo", { keys: keys(ownKeys.toggleInspector) })}
          aria-label={t("page.info")}
          aria-pressed={info}
          onClick={() => {
            if (info) setTodosOf("");
            setCard(st, !info, listed);
          }}
        >
          <Icon name="sidebar" className="flip" />
        </button>}
      </div>
      <div className={`dwrap ${docked ? "dock" : ""}`}>
        <div className="dmain" ref={dmainRef} style={{ position: "relative" }}>
          <OpenInChanges.Provider value={openInChanges}>
            <Chat key={s.sessionId} s={s} events={events} draft={draft} />
          </OpenInChanges.Provider>
          <MiniAssistantPopover key={`mini:${s.sessionId}`} s={s} containerRef={dmainRef} />
          {changes && <Changes key={s.sessionId} s={s} focus={focus} />}
          {showStats && <SessionStatsOverlay key={s.sessionId} s={s} onClose={() => setStatsOf("")} />}
        </div>
        {showTodos ? <SessionTodos key={s.sessionId} s={s} onClose={() => setTodosOf("")} /> : info && <SessionList s={s} />}
        {moreOpen && (
          <div className="session-more-menu" role="menu" aria-label={t("inspector.more")} ref={moreRef}>
            <button
              type="button"
              role="menuitem"
              className="session-more-item"
              onClick={() => {
                setMoreOpen(false);
                setChangesOf("");
                setStatsOf("");
                // Opened, the right column shows it: docked as drawn when it was not shown (工单 #270).
                if (!showTodos && card === "hidden") setCard(st, true, listed);
                setTodosOf(showTodos ? "" : s.sessionId);
              }}
            >
              <Icon name="checklist" className="sm" />
              <span>{t("extras.todosTitle")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="session-more-item"
              disabled={restarting}
              onClick={() => {
                setMoreOpen(false);
                void onRestart();
              }}
            >
              <Icon name="retry" className="sm" />
              <span>{t("extras.restartTitle")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="session-more-item"
              onClick={() => {
                setMoreOpen(false);
                st.set({ sheet: { kind: "forward", s, ...latestMessage(events) } });
              }}
            >
              <Icon name="reply" className="sm" />
              <span>{t("extras.forwardTitle")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="session-more-item"
              onClick={() => {
                setMoreOpen(false);
                st.set({ sheet: { kind: "handoff", s } });
              }}
            >
              <Icon name="branch" className="sm" />
              <span>{t("extras.handoffTitle")}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              className="session-more-item"
              onClick={() => {
                setMoreOpen(false);
                st.set({ sheet: { kind: "schedule", s } });
              }}
            >
              <Icon name="clock" className="sm" />
              <span>{t("extras.scheduleTitle")}</span>
            </button>
          </div>
        )}
        {settingsAnim.shown && <SettingsMenu s={s} leaving={settingsAnim.leaving} onClose={() => setSettings(false)} />}
      </div>
    </>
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
    <div className={`insp-pop ${leaving ? "leaving" : ""}`} inert={leaving} role="dialog" aria-label={t("page.settings")} ref={ref}>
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
function useMarkSeen(s: Session) {
  const front = useInFront();
  const news = openedNews(s);
  useEffect(() => {
    if (front && news !== "") local.markSessionSeen({ sessionId: s.sessionId, opened: true }).catch(() => {});
  }, [s.sessionId, news, front]);
}
