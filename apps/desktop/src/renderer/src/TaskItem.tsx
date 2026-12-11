import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { agoText, codingAgentShort, livenessOf, sessionStateOf, stateLine } from "@aide/core";
import { AgentLogo } from "@aide/ui";
import { useNow, useStore } from "./store";
import { taskRows, type TaskRow } from "./tasks";
import "./dsh/dsh.css";
import "./tasks.css";

/**
 * The work handed out (工单 #27), as each bot's task board (工单 #97, #102) reads it, so it says of a task what every
 * screen says. It was 任务动态's until that page went (工单 #270); the board stayed.
 */
export function useTaskRows(interval = 5_000): TaskRow[] {
  const st = useStore();
  const now = useNow(interval);
  return useMemo(
    () => taskRows(st.sessions, st.clients, (s) => sessionStateOf(st.lastKnown(s.sessionId) ?? s, livenessOf(st.machines.find((m) => m.machineId === s.machineId)), st.stateLimits, now), now),
    [st, now],
  );
}

/** One task: who gave it to which agent, where it runs, what it is doing and its state; a click opens the session. */
export function TaskItem({ r, now }: { r: TaskRow; now: Date }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const s = r.session;
  const machine = st.machines.find((m) => m.machineId === s.machineId)?.machineName || s.machineId;
  const doing = r.doing.kind === "tool" ? t("tasks.usingTool", { tool: r.doing.text }) : r.doing.text;
  const mark = r.rank === 0 ? "warn" : r.rank === 1 ? "busy" : "";
  return (
    <li className="dsh-row task-row" aria-label={s.title || s.sessionId}>
      <button className="link task-open" onClick={() => st.select(s.sessionId)} title={t("tasks.open")}>
        <AgentLogo agent={s.agent} size={20} />
        <span className="t">
          <b>{s.title || s.projectId}</b>
          <span>
            {[`${r.dispatcher} → ${codingAgentShort(s.agent)}`, `${machine}/${s.projectId}`, r.startedAt ? t("tasks.started", { ago: agoText(r.startedAt, now) }) : "", r.lastActivity ? t("tasks.lastActivity", { ago: agoText(r.lastActivity, now) }) : ""]
              .filter(Boolean)
              .join(" · ")}
          </span>
          <span className="dsh-msg">{doing}</span>
        </span>
        <span className={`task-state ${mark}`}>{stateLine(r.view)}</span>
      </button>
    </li>
  );
}
