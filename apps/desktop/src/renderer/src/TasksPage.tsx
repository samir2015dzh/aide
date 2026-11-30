import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  agoText, codingAgentShort, codingAgentTitle, dateOf, livenessOf, sessionStateOf, silentBurnsOf, stateLine, tokensText, type SilentBurnEntry,
} from "@aide/core";
import { AgentLogo, Mark } from "@aide/ui";
import { local } from "./api";
import { Icon } from "./icons";
import { useNow, useStore } from "./store";
import { dispatchers, taskRows, type TaskRow } from "./tasks";
import "./dsh/dsh.css";
import "./tasks.css";
import "./overview/overview.css";

/**
 * The work handed out, as 任务动态 has it: the one reckoning the page, the sidebar's count and each bot's task board
 * (工单 #97, #102) all read, so they say the same of a task.
 */
export function useTaskRows(interval = 5_000): TaskRow[] {
  const st = useStore();
  const now = useNow(interval);
  return useMemo(
    () => taskRows(st.sessions, st.clients, (s) => sessionStateOf(st.lastKnown(s.sessionId) ?? s, livenessOf(st.machines.find((m) => m.machineId === s.machineId)), st.stateLimits, now), now),
    [st, now],
  );
}

/** How many of the work handed out need a look (asks, failed, stalled, lost, silent quota burns), for the sidebar. */
export function useTaskLook(): number {
  const st = useStore();
  return useTaskRows(30_000).filter((r) => r.rank === 0).length + silentBurnsOf(st.machines).length;
}

/**
 * 任务动态 (work order #27): what the owner's agents (Muse first) handed out
 * through Aide, and how each is going — what it is doing (from the session
 * itself), its state as every screen says it (stalled, lost · last known …),
 * where it runs, when it started and was last heard of. A click opens the
 * session. Needing a look comes first.
 */
export function TasksPage() {
  const { t } = useTranslation("common");
  const st = useStore();
  const now = useNow(5_000);
  const [only, setOnly] = useState("");
  const rows = useTaskRows();
  const burns = useMemo(() => silentBurnsOf(st.machines), [st.machines]);
  const who = dispatchers(rows);
  const shown = only ? rows.filter((r) => r.dispatcherId === only) : rows;
  const counts = [0, 1, 2, 3].map((k) => shown.filter((r) => r.rank === k).length);
  return (
    <div className="dsh">
      <section className="dsh-view tasks" aria-label={t("tasks.title")}>
          <h1>{t("tasks.title")}</h1>
          <p className="dsh-note">{t("tasks.note")}</p>
          {burns.length > 0 && (
            <section className="tasks-burns" data-testid="tasks-silent-burns" aria-label={t("tasks.silentBurnHead")}>
              <div className="sec-h">{t("tasks.silentBurnHead")}<span className="n">{burns.length}</span></div>
              <ul className="held-list">
                {burns.map((entry) => (
                  <SilentBurnTaskRow key={entry.key} entry={entry} now={now} />
                ))}
              </ul>
            </section>
          )}
          {rows.length > 0 && (
            <p className="dsh-note" aria-label={t("tasks.summary")}>
              {[
                counts[0] ? t("tasks.needLook", { count: counts[0] }) : "",
                counts[1] ? t("tasks.atWork", { count: counts[1] }) : "",
                counts[2] ? t("tasks.doneUnseen", { count: counts[2] }) : "",
                counts[3] ? t("tasks.done", { count: counts[3] }) : "",
              ]
                .filter(Boolean)
                .join(" · ")}
            </p>
          )}
          {who.length > 1 && (
            <div className="tasks-who" role="group" aria-label={t("tasks.dispatchers")}>
              <button className={`btn sm ${only === "" ? "primary" : ""}`} aria-pressed={only === ""} onClick={() => setOnly("")}>
                {t("tasks.everyone", { count: rows.length })}
              </button>
              {who.map((d) => (
                <button key={d.id} className={`btn sm ${only === d.id ? "primary" : ""}`} aria-pressed={only === d.id} onClick={() => setOnly(only === d.id ? "" : d.id)}>
                  {d.name} · {d.count}
                </button>
              ))}
            </div>
          )}
          {/* The same empty state as the overview's (工单 #140 P23): the mark at rest, what will show here. */}
          {rows.length === 0 && burns.length === 0 && (
            <div className="wrest" role="status">
              <Mark size={34} className="wrest-mark" />
              <b>{t("tasks.none")}</b>
              <p>{t("tasks.noneHint")}</p>
            </div>
          )}
          <ul className="held-list" aria-label={t("tasks.list")}>
            {shown.map((r) => (
              <TaskItem key={r.session.sessionId} r={r} now={now} />
            ))}
          </ul>
        </section>
      </div>
  );
}

function SilentBurnTaskRow({ entry, now }: { entry: SilentBurnEntry; now: Date }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [busy, setBusy] = useState(false);
  const { alert, machineName } = entry;
  const title = alert.title || st.sessions.find((s) => s.sessionId === alert.sessionId)?.title || alert.sessionId.slice(0, 8);
  const since = dateOf(alert.unattendedSince);
  const tokens = tokensText(alert.burnedInputTokens + alert.burnedOutputTokens);
  const meta = [
    codingAgentTitle(alert.agent || "antigravity"),
    machineName,
    t("tasks.burnMeta", { turns: alert.burnedTurns, tokens }),
    alert.costUsd > 0 ? `~$${alert.costUsd.toFixed(4)}` : "",
    since ? t("tasks.burnSince", { ago: agoText(since, now) }) : "",
  ]
    .filter(Boolean)
    .join(" · ");

  const stopNow = () => {
    if (!alert.sessionId || busy) return;
    setBusy(true);
    void st
      .run(() => local.interruptSession({ sessionId: alert.sessionId }), t("tasks.stopped", { title }))
      .finally(() => setBusy(false));
  };

  return (
    <li className="dsh-row held-row task-burn-row" aria-label={title}>
      <AgentLogo agent={alert.agent || "antigravity"} size={20} />
      <div className="t">
        <b>{title}</b>
        <span>{meta}</span>
        {alert.detail && <span className="dsh-msg">{alert.detail}</span>}
      </div>
      <div className="held-actions">
        {alert.sessionId !== "" && (
          <button type="button" className="btn sm primary" data-testid="task-burn-stop" disabled={busy} onClick={stopNow}>
            <Icon name="stop" className="sm" />
            {t("tasks.stopNow")}
          </button>
        )}
        {alert.sessionId !== "" && (
          <button type="button" className="btn sm" onClick={() => st.select(alert.sessionId)}>
            {t("tasks.open")}
          </button>
        )}
      </div>
    </li>
  );
}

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
