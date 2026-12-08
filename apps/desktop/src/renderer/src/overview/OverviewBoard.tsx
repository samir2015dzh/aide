import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { agoText, codingAgentShort, displayTitle, updatedDate } from "@aide/core";
import { SessionStatus, type AgentTodo, type Session } from "@aide/proto/session";
import { AgentLogo } from "@aide/ui";
import { local } from "../api";
import { Icon } from "../icons";
import { errorText, useStore } from "../store";
import "./overviewBoard.css";

const COLLAPSE_KEY = "aide.overview.board.collapsed.v1";

import { classifyOverviewLane, type OverviewLane as Lane } from "./overviewLane";
export { classifyOverviewLane };

function loadCollapsed(): Set<string> {
  try {
    const raw = JSON.parse(localStorage.getItem(COLLAPSE_KEY) ?? "[]");
    return new Set(Array.isArray(raw) ? raw.filter((x) => typeof x === "string") : []);
  } catch {
    return new Set();
  }
}

/**
 * Global status overview board (工单 #254) + aggregated Agent Todos (工单 #268):
 * Groups active sessions by machine, split into 3 status lanes (Working / Done-unread / Idle)
 * with avatar tiles, collapsible machine groups, expand-to-main-area mode, and direct click-to-session.
 */
export function OverviewBoard({ now }: { now: Date }) {
  const { t } = useTranslation("overview");
  const st = useStore();
  const [collapsed, setCollapsed] = useState<Set<string>>(loadCollapsed);
  const [expanded, setExpanded] = useState(false);
  const [todos, setTodos] = useState<AgentTodo[]>([]);
  const [todoBusy, setTodoBusy] = useState<string>("");

  const toggleGroup = (machineId: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (!next.delete(machineId)) next.add(machineId);
      try {
        localStorage.setItem(COLLAPSE_KEY, JSON.stringify([...next]));
      } catch {
        // Ignore storage unavailability.
      }
      return next;
    });
  };

  useEffect(() => {
    let live = true;
    local.listAgentTodos({ includeDone: false }).then(
      (res) => live && setTodos(res.todos),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [st.sessions.length, st.machines.length]);

  const toggleTodo = async (todo: AgentTodo) => {
    setTodoBusy(todo.todoId);
    try {
      const nextDone = !todo.done;
      await local.upsertAgentTodo({
        machineId: todo.machineId,
        todo: { todoId: todo.todoId, sessionId: todo.sessionId, title: todo.title, note: todo.note, done: nextDone },
      });
      setTodos((prev) => prev.filter((x) => x.todoId !== todo.todoId));
    } catch (e) {
      st.show(errorText(e));
    } finally {
      setTodoBusy("");
    }
  };

  const machineGroups = useMemo(() => {
    const active = st.sessions.filter((s) => s.status !== SessionStatus.ARCHIVED);
    const byMachine = new Map<string, Session[]>();
    for (const m of st.machines) byMachine.set(m.machineId, []);
    for (const s of active) {
      const list = byMachine.get(s.machineId) ?? [];
      list.push(s);
      byMachine.set(s.machineId, list);
    }
    return [...byMachine.entries()]
      .map(([machineId, list]) => {
        const m = st.machines.find((x) => x.machineId === machineId);
        const lanes: Record<Lane, Session[]> = { working: [], doneUnread: [], idle: [] };
        for (const s of list) lanes[classifyOverviewLane(s)].push(s);
        return {
          machineId,
          name: m?.local ? t("thisMac") : (m?.machineName ?? machineId),
          online: !!(m?.online || m?.local),
          local: !!m?.local,
          total: list.length,
          lanes,
        };
      })
      .sort((a, b) => Number(b.local) - Number(a.local) || Number(b.online) - Number(a.online) || a.name.localeCompare(b.name));
  }, [st.sessions, st.machines, t]);

  const openSession = (s: Session) => st.set({ selection: { kind: "session", id: s.sessionId } });

  return (
    <section className={`ov-board ${expanded ? "expanded" : ""}`} aria-label={t("board.title")}>
      <div className="ov-board-h">
        <div className="ov-board-ht">
          <Icon name="grid" className="sm" />
          <h2>{t("board.title")}</h2>
          <span className="ov-board-sub">{t("board.subtitle")}</span>
        </div>
        <div className="ov-board-acts">
          <button
            type="button"
            className="btn sm"
            onClick={() => setExpanded((x) => !x)}
            aria-pressed={expanded}
          >
            <Icon name="expand" className="sm" />
            {expanded ? t("board.collapseMain") : t("board.expandMain")}
          </button>
        </div>
      </div>

      {machineGroups.length === 0 ? (
        <p className="ov-board-empty">{t("board.empty")}</p>
      ) : (
        <div className="ov-board-groups">
          {machineGroups.map((g) => {
            const isCollapsed = collapsed.has(g.machineId);
            return (
              <div key={g.machineId} className="ov-mgroup" data-machine-id={g.machineId}>
                <button
                  type="button"
                  className="ov-mgroup-h"
                  aria-expanded={!isCollapsed}
                  onClick={() => toggleGroup(g.machineId)}
                >
                  <Icon name={isCollapsed ? "chevR" : "chevD"} className="sm" />
                  <span className={`ov-dot ${g.online ? "on" : "off"}`} aria-hidden="true" />
                  <span className="ov-mgroup-name">{g.name}</span>
                  <span className="ov-mgroup-counts">
                    {g.lanes.working.length > 0 && (
                      <span className="ov-pill working">{t("board.lane.working")} {g.lanes.working.length}</span>
                    )}
                    {g.lanes.doneUnread.length > 0 && (
                      <span className="ov-pill done">{t("board.lane.doneUnread")} {g.lanes.doneUnread.length}</span>
                    )}
                    <span className="ov-pill idle">{t("board.lane.idle")} {g.lanes.idle.length}</span>
                  </span>
                </button>
                {!isCollapsed && (
                  <div className="ov-lanes">
                    {(["working", "doneUnread", "idle"] as const).map((lane) => {
                      const items = g.lanes[lane];
                      return (
                        <div key={lane} className={`ov-lane ${lane}`}>
                          <div className="ov-lane-h">
                            <span className={`ov-lane-dot ${lane}`} aria-hidden="true" />
                            <span>{t(`board.lane.${lane}`)}</span>
                            <span className="ov-lane-n">{items.length}</span>
                          </div>
                          {items.length === 0 ? (
                            <div className="ov-lane-none">—</div>
                          ) : (
                            <div className="ov-tiles">
                              {items.map((s) => {
                                const at = updatedDate(s);
                                return (
                                  <button
                                    key={s.sessionId}
                                    type="button"
                                    className={`ov-tile ${lane}`}
                                    title={`${displayTitle(s)} (${codingAgentShort(s.agent)})`}
                                    onClick={() => openSession(s)}
                                  >
                                    <span className="ov-tile-av">
                                      <AgentLogo agent={s.agent} size={22} />
                                      <i className={`ov-tile-badge ${lane}`} aria-hidden="true" />
                                    </span>
                                    <span className="ov-tile-meta">
                                      <span className="ov-tile-title">{displayTitle(s)}</span>
                                      <span className="ov-tile-sub">
                                        {codingAgentShort(s.agent)}
                                        {s.projectId ? ` · ${s.projectId}` : ""}
                                        {at ? ` · ${agoText(at, now)}` : ""}
                                      </span>
                                    </span>
                                  </button>
                                );
                              })}
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {todos.length > 0 && (
        <div className="ov-todos" role="region" aria-label={t("board.todosTitle")}>
          <div className="ov-todos-h">
            <Icon name="checklist" className="sm" />
            <h3>{t("board.todosTitle")}</h3>
            <span className="ov-lane-n">{todos.length}</span>
          </div>
          <ul className="ov-todo-list">
            {todos.slice(0, 12).map((todo) => (
              <li key={todo.todoId} className="ov-todo-item">
                <input
                  type="checkbox"
                  checked={todo.done}
                  disabled={todoBusy === todo.todoId}
                  onChange={() => void toggleTodo(todo)}
                  aria-label={todo.title}
                />
                <span className="ov-todo-body">
                  <b>{todo.title}</b>
                  {todo.note && <small>{todo.note}</small>}
                </span>
                {todo.sessionId && (
                  <button
                    type="button"
                    className="link sm"
                    onClick={() => st.set({ selection: { kind: "session", id: todo.sessionId } })}
                  >
                    {todo.sessionTitle || todo.sessionId.slice(0, 12)}
                  </button>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}
