import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { codingAgentShort, displayTitle } from "@aide/core";
import { SessionStatus, type Session } from "@aide/proto/session";
import { AgentLogo } from "@aide/ui";
import { local } from "../api";
import { Icon } from "../icons";
import { useSessionEvents } from "../session/events";
import { errorText, useStore } from "../store";
import "../workspaces.css";

const BOARD_STATE_KEY = "aide.adhd.board.v1";
const DRAFTS_KEY = "aide.adhd.drafts.v1";
const MAX_TILES = 12;

type BoardState = {
  sessionIds: string[];
  columns: number; // 0 = auto, 2..6
  fontSize: number; // 11..16
  sidebarWidth: number;
};

function loadBoardState(): BoardState {
  try {
    const raw = JSON.parse(localStorage.getItem(BOARD_STATE_KEY) ?? "{}");
    return {
      sessionIds: Array.isArray(raw.sessionIds) ? raw.sessionIds.filter((x: unknown) => typeof x === "string").slice(0, MAX_TILES) : [],
      columns: typeof raw.columns === "number" && raw.columns >= 0 && raw.columns <= 6 ? raw.columns : 0,
      fontSize: typeof raw.fontSize === "number" && raw.fontSize >= 11 && raw.fontSize <= 16 ? raw.fontSize : 13,
      sidebarWidth: typeof raw.sidebarWidth === "number" && raw.sidebarWidth >= 180 && raw.sidebarWidth <= 420 ? raw.sidebarWidth : 240,
    };
  } catch {
    return { sessionIds: [], columns: 0, fontSize: 13, sidebarWidth: 240 };
  }
}

function loadDrafts(): Record<string, string> {
  try {
    const raw = JSON.parse(localStorage.getItem(DRAFTS_KEY) ?? "{}");
    return raw && typeof raw === "object" ? raw : {};
  } catch {
    return {};
  }
}

/**
 * ADHD Parallel Session Board (工单 #262).
 * Separate entry from #254 Overview: pick up to 12 cross-machine sessions side-by-side,
 * independent streams/drafts/composers, removing a tile never stops/closes the session,
 * auto or 2-6 columns, resizable sidebar, drag reorder, zoom one tile, font size 11-16px.
 */
export function AdhdBoardPage() {
  const { t } = useTranslation("common");
  const st = useStore();
  const [board, setBoard] = useState<BoardState>(loadBoardState);
  const [drafts, setDrafts] = useState<Record<string, string>>(loadDrafts);
  const [zoomedId, setZoomedId] = useState("");
  const [dragId, setDragId] = useState("");
  const resizing = useRef(false);

  useEffect(() => {
    try {
      localStorage.setItem(BOARD_STATE_KEY, JSON.stringify(board));
    } catch {
      // Ignore storage errors.
    }
  }, [board]);

  useEffect(() => {
    try {
      localStorage.setItem(DRAFTS_KEY, JSON.stringify(drafts));
    } catch {
      // Ignore storage errors.
    }
  }, [drafts]);

  useEffect(() => {
    if (!zoomedId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setZoomedId("");
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [zoomedId]);

  const activeSessions = useMemo(
    () => st.sessions.filter((s) => s.status !== SessionStatus.ARCHIVED),
    [st.sessions],
  );

  const selectedSessions = useMemo(() => {
    const byId = new Map(activeSessions.map((s) => [s.sessionId, s]));
    return board.sessionIds.map((id) => byId.get(id)).filter((s): s is Session => !!s);
  }, [activeSessions, board.sessionIds]);

  const togglePick = (sessionId: string) => {
    setBoard((prev) => {
      if (prev.sessionIds.includes(sessionId)) {
        if (zoomedId === sessionId) setZoomedId("");
        return { ...prev, sessionIds: prev.sessionIds.filter((x) => x !== sessionId) };
      }
      if (prev.sessionIds.length >= MAX_TILES) {
        st.show(t("adhd.maxTiles", { max: MAX_TILES }));
        return prev;
      }
      return { ...prev, sessionIds: [...prev.sessionIds, sessionId] };
    });
  };

  const reorderTile = (fromId: string, toId: string) => {
    if (!fromId || !toId || fromId === toId) return;
    setBoard((prev) => {
      const next = [...prev.sessionIds];
      const fi = next.indexOf(fromId);
      const ti = next.indexOf(toId);
      if (fi < 0 || ti < 0) return prev;
      const [moved] = next.splice(fi, 1);
      next.splice(ti, 0, moved);
      return { ...prev, sessionIds: next };
    });
  };

  const onResizeStart = () => {
    resizing.current = true;
    const onMove = (e: MouseEvent) => {
      if (!resizing.current) return;
      const w = Math.min(420, Math.max(180, e.clientX - 200));
      setBoard((prev) => ({ ...prev, sidebarWidth: w }));
    };
    const onUp = () => {
      resizing.current = false;
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const gridStyle = useMemo(() => {
    if (zoomedId) return { gridTemplateColumns: "1fr" };
    if (board.columns >= 2 && board.columns <= 6) {
      return { gridTemplateColumns: `repeat(${board.columns}, minmax(0, 1fr))` };
    }
    return { gridTemplateColumns: "repeat(auto-fit, minmax(340px, 1fr))" };
  }, [board.columns, zoomedId]);

  const visibleTiles = zoomedId ? selectedSessions.filter((s) => s.sessionId === zoomedId) : selectedSessions;

  return (
    <div className="ws-page">
      <header className="ws-head">
        <div>
          <h1>
            <Icon name="grid" className="sm" />
            {t("adhd.title")}
          </h1>
          <div className="ws-head-sub">
            {t("adhd.subtitle", { count: selectedSessions.length, max: MAX_TILES })}
          </div>
        </div>
        <div className="ws-head-acts">
          <label className="ws-row" style={{ fontSize: 12 }}>
            {t("adhd.columns")}
            <select
              className="field sm"
              value={board.columns}
              onChange={(e) => setBoard((prev) => ({ ...prev, columns: Number(e.target.value) }))}
            >
              <option value={0}>{t("adhd.autoCols")}</option>
              {[2, 3, 4, 5, 6].map((n) => (
                <option key={n} value={n}>{n}</option>
              ))}
            </select>
          </label>
          <label className="ws-row" style={{ fontSize: 12 }}>
            {t("adhd.fontSize")} ({board.fontSize}px)
            <input
              type="range"
              min={11}
              max={16}
              value={board.fontSize}
              onChange={(e) => setBoard((prev) => ({ ...prev, fontSize: Number(e.target.value) }))}
            />
          </label>
          {zoomedId && (
            <button type="button" className="btn sm" onClick={() => setZoomedId("")}>
              {t("adhd.exitZoom")}
            </button>
          )}
        </div>
      </header>

      <div className="ws-split">
        <aside className="ws-side" style={{ width: board.sidebarWidth }}>
          <div style={{ fontSize: 12, fontWeight: 600 }}>{t("adhd.pickSessions")}</div>
          {st.machines.map((m) => {
            const list = activeSessions.filter((s) => s.machineId === m.machineId);
            if (list.length === 0) return null;
            return (
              <div key={m.machineId} style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                <div style={{ fontSize: 11, fontWeight: 600, color: "var(--muted)" }}>{m.machineName}</div>
                {list.map((s) => {
                  const picked = board.sessionIds.includes(s.sessionId);
                  return (
                    <button
                      key={s.sessionId}
                      type="button"
                      className={`btn sm ${picked ? "primary" : ""}`}
                      style={{ justifyContent: "flex-start" }}
                      aria-pressed={picked}
                      onClick={() => togglePick(s.sessionId)}
                    >
                      <AgentLogo agent={s.agent} size={14} />
                      <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        {displayTitle(s)}
                      </span>
                    </button>
                  );
                })}
              </div>
            );
          })}
        </aside>
        <div className="ws-resizer" role="separator" aria-orientation="vertical" onMouseDown={onResizeStart} />

        <div className="ws-main">
          {visibleTiles.length === 0 ? (
            <div className="ws-body">
              <div className="ws-card">
                <b>{t("adhd.emptyTitle")}</b>
                <span className="ws-head-sub">{t("adhd.emptyHint")}</span>
              </div>
            </div>
          ) : (
            <div className="adhd-grid" style={gridStyle}>
              {visibleTiles.map((s) => (
                <AdhdTile
                  key={s.sessionId}
                  s={s}
                  fontSize={board.fontSize}
                  zoomed={zoomedId === s.sessionId}
                  draft={drafts[s.sessionId] ?? ""}
                  onDraftChange={(v) => setDrafts((prev) => ({ ...prev, [s.sessionId]: v }))}
                  onRemove={() => togglePick(s.sessionId)}
                  onToggleZoom={() => setZoomedId((z) => (z === s.sessionId ? "" : s.sessionId))}
                  onOpenFull={() => st.set({ selection: { kind: "session", id: s.sessionId } })}
                  onDragStart={() => setDragId(s.sessionId)}
                  onDropOn={() => {
                    reorderTile(dragId, s.sessionId);
                    setDragId("");
                  }}
                />
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

function AdhdTile({
  s,
  fontSize,
  zoomed,
  draft,
  onDraftChange,
  onRemove,
  onToggleZoom,
  onOpenFull,
  onDragStart,
  onDropOn,
}: {
  s: Session;
  fontSize: number;
  zoomed: boolean;
  draft: string;
  onDraftChange: (v: string) => void;
  onRemove: () => void;
  onToggleZoom: () => void;
  onOpenFull: () => void;
  onDragStart: () => void;
  onDropOn: () => void;
}) {
  const { t } = useTranslation("common");
  const st = useStore();
  const { events, draft: liveDraft } = useSessionEvents(s.sessionId, s.progress?.lastEventSeq ?? 0n);
  const [sending, setSending] = useState(false);
  const streamRef = useRef<HTMLDivElement>(null);

  const messages = useMemo(() => {
    const out: { id: string; role: "user" | "agent"; text: string }[] = [];
    for (const ev of events) {
      if (ev.kind.case === "userMessage" && ev.kind.value.text) {
        out.push({ id: String(ev.seq), role: "user", text: ev.kind.value.text });
      } else if (ev.kind.case === "agentMessage" && ev.kind.value.text) {
        out.push({ id: String(ev.seq), role: "agent", text: ev.kind.value.text });
      }
    }
    if (liveDraft) out.push({ id: "live-draft", role: "agent", text: liveDraft });
    return out.slice(-24);
  }, [events, liveDraft]);

  useEffect(() => {
    const el = streamRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages.length, liveDraft]);

  const send = async () => {
    const text = draft.trim();
    if (!text || sending) return;
    setSending(true);
    try {
      await local.sendMessage({ sessionId: s.sessionId, text });
      onDraftChange("");
    } catch (e) {
      st.show(errorText(e));
    } finally {
      setSending(false);
    }
  };

  const machineName = st.machines.find((m) => m.machineId === s.machineId)?.machineName ?? s.machineId;
  const running = s.status === SessionStatus.RUNNING || s.status === SessionStatus.QUEUED || s.status === SessionStatus.PREPARING;

  return (
    <article
      className={`adhd-tile ${zoomed ? "zoomed" : ""}`}
      draggable
      onDragStart={onDragStart}
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault();
        onDropOn();
      }}
    >
      <header className="adhd-tile-h">
        <AgentLogo agent={s.agent} size={15} />
        <span className="adhd-tile-title" title={`${displayTitle(s)} (${machineName})`}>
          {displayTitle(s)}
        </span>
        <span className={`ws-badge ${running ? "running" : ""}`}>
          {codingAgentShort(s.agent)} · {machineName}
        </span>
        <button type="button" className="tb" title={t("adhd.zoom")} onClick={onToggleZoom}>
          <Icon name="expand" className="sm" />
        </button>
        <button type="button" className="tb" title={t("botComms.openSession")} onClick={onOpenFull}>
          <Icon name="ext" className="sm" />
        </button>
        <button type="button" className="tb" title={t("adhd.removeTile")} onClick={onRemove}>
          <Icon name="x" className="sm" />
        </button>
      </header>
      <div className="adhd-stream" ref={streamRef} style={{ fontSize }}>
        {messages.length === 0 ? (
          <span className="ws-head-sub">{t("adhd.noMessages")}</span>
        ) : (
          messages.map((m) => (
            <div key={m.id} className={`adhd-msg ${m.role}`}>{m.text}</div>
          ))
        )}
      </div>
      <div className="adhd-compose">
        <textarea
          className="field sm"
          placeholder={t("adhd.replyPlaceholder")}
          value={draft}
          onChange={(e) => onDraftChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <button type="button" className="btn sm primary" disabled={sending || !draft.trim()} onClick={() => void send()}>
          {t("adhd.send")}
        </button>
      </div>
    </article>
  );
}
