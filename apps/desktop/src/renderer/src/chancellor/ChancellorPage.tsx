import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { codingAgentShort } from "@aide/core";
import type { Persona } from "@aide/proto/identity";
import {
  ChancellorMode,
  TicketState,
  type ChancellorConfig,
  type ChancellorGoal,
  type ChancellorTicket,
} from "@aide/proto/local";
import { codingAgentIds } from "@aide/ui";
import { local } from "../api";
import { Icon } from "../icons";
import { errorText, useStore } from "../store";
import "../workspaces.css";

const ticketColumns: { state: TicketState; key: "queued" | "running" | "waiting" | "pendingReview" | "done" | "cancelled"; cls: string }[] = [
  { state: TicketState.QUEUED, key: "queued", cls: "" },
  { state: TicketState.RUNNING, key: "running", cls: "running" },
  { state: TicketState.WAITING, key: "waiting", cls: "waiting" },
  { state: TicketState.PENDING_REVIEW, key: "pendingReview", cls: "pending_review" },
  { state: TicketState.DONE, key: "done", cls: "done" },
  { state: TicketState.CANCELLED, key: "cancelled", cls: "err" },
];

/**
 * Superagent / Chancellor ticket orchestration control plane (工单 #261).
 * Separate entry from Team Work (#260): coordinator breaks goals into tickets,
 * owner controls ask/auto mode, engine whitelist, max concurrency, approve/pause/cancel/inject context.
 */
export function ChancellorPage() {
  const { t } = useTranslation("common");
  const st = useStore();
  const [config, setConfig] = useState<ChancellorConfig | null>(null);
  const [goals, setGoals] = useState<ChancellorGoal[]>([]);
  const [tickets, setTickets] = useState<ChancellorTicket[]>([]);
  const [savedAgents, setSavedAgents] = useState<Persona[]>([]);
  const [goalTitle, setGoalTitle] = useState("");
  const [goalBrief, setGoalBrief] = useState("");
  const [newTicketTitle, setNewTicketTitle] = useState("");
  const [newTicketDesc, setNewTicketDesc] = useState("");
  const [newTicketMachine, setNewTicketMachine] = useState("");
  const [newTicketAgent, setNewTicketAgent] = useState("claude");
  const [newTicketProject, setNewTicketProject] = useState("");
  const [newTicketSavedAgent, setNewTicketSavedAgent] = useState("");
  const [injectText, setInjectText] = useState("");
  const [activeGoalId, setActiveGoalId] = useState("");
  const [showConfig, setShowConfig] = useState(false);

  const load = useCallback(async () => {
    try {
      const [chRes, pRes] = await Promise.all([
        local.getChancellor({}),
        local.listPersonas({}).catch(() => ({ personas: [] as Persona[] })),
      ]);
      if (chRes.config) setConfig(chRes.config);
      setGoals(chRes.goals);
      setTickets(chRes.tickets);
      setSavedAgents(pRes.personas);
      if (!activeGoalId && chRes.goals.length > 0) setActiveGoalId(chRes.goals[0].goalId);
    } catch (e) {
      st.show(errorText(e));
    }
  }, [activeGoalId, st]);

  useEffect(() => {
    void load();
    const id = setInterval(() => void load(), 3000);
    return () => clearInterval(id);
  }, [load]);

  useEffect(() => {
    if (!newTicketMachine && st.machines.length > 0) {
      const m = st.machines.find((x) => x.local) ?? st.machines[0];
      setNewTicketMachine(m.machineId);
      const p = st.projects.find((x) => x.machineId === m.machineId);
      if (p) setNewTicketProject(p.projectId);
    }
  }, [newTicketMachine, st.machines, st.projects]);

  const saveConfig = async (next: ChancellorConfig) => {
    try {
      const saved = await local.saveChancellorConfig({ config: next });
      setConfig(saved);
      st.show(t("chancellor.configSaved"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const launchGoal = async () => {
    if (!goalBrief.trim()) return;
    try {
      const res = await local.startChancellorGoal({
        title: goalTitle.trim(),
        brief: goalBrief.trim(),
      });
      if (res.goal) setActiveGoalId(res.goal.goalId);
      setGoalTitle("");
      setGoalBrief("");
      await load();
      st.show(t("chancellor.goalStarted"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const addTicket = async () => {
    if (!newTicketTitle.trim()) return;
    try {
      await local.createChancellorTicket({
        goalId: activeGoalId,
        title: newTicketTitle.trim(),
        description: newTicketDesc.trim() || newTicketTitle.trim(),
        assigneeMachineId: newTicketMachine,
        assigneeAgent: newTicketAgent,
        assigneeProjectId: newTicketProject,
        assigneeSavedAgentId: newTicketSavedAgent,
      });
      setNewTicketTitle("");
      setNewTicketDesc("");
      await load();
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const approveTicket = async (ticketId: string) => {
    try {
      await local.approveChancellorTicket({ ticketId });
      await load();
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const ticketAction = async (ticketId: string, action: string, note = "") => {
    try {
      await local.updateChancellorTicket({ ticketId, action, note });
      await load();
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const injectContext = async () => {
    if (!activeGoalId || !injectText.trim()) return;
    try {
      await local.injectChancellorContext({ goalId: activeGoalId, context: injectText.trim() });
      setInjectText("");
      await load();
      st.show(t("chancellor.contextInjected"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const visibleTickets = useMemo(
    () => (activeGoalId ? tickets.filter((tk) => tk.goalId === activeGoalId) : tickets),
    [tickets, activeGoalId],
  );

  const toggleAllowedEngine = (eng: string) => {
    if (!config) return;
    const exists = config.allowedEngines.includes(eng);
    const nextList = exists ? config.allowedEngines.filter((x) => x !== eng) : [...config.allowedEngines, eng];
    void saveConfig({ ...config, allowedEngines: nextList } as ChancellorConfig);
  };

  return (
    <div className="ws-page">
      <header className="ws-head">
        <div>
          <h1>
            <Icon name="bolt" className="sm" />
            {t("chancellor.title")}
          </h1>
          <div className="ws-head-sub">{t("chancellor.subtitle")}</div>
        </div>
        <div className="ws-head-acts">
          {config && (
            <div className="ws-tabs" role="group" aria-label={t("chancellor.mode")}>
              <button
                type="button"
                className={`ws-tab ${config.mode === ChancellorMode.ASK ? "on" : ""}`}
                onClick={() => void saveConfig({ ...config, mode: ChancellorMode.ASK } as ChancellorConfig)}
              >
                {t("chancellor.modeAsk")}
              </button>
              <button
                type="button"
                className={`ws-tab ${config.mode === ChancellorMode.AUTO ? "on" : ""}`}
                onClick={() => void saveConfig({ ...config, mode: ChancellorMode.AUTO } as ChancellorConfig)}
              >
                {t("chancellor.modeAuto")}
              </button>
            </div>
          )}
          <button type="button" className="btn sm" onClick={() => setShowConfig((x) => !x)}>
            <Icon name="gear" className="sm" />
            {t("chancellor.controlPlane")}
          </button>
        </div>
      </header>

      <div className="ws-body">
        {showConfig && config && (
          <section className="ws-card">
            <div className="ws-row">
              <label style={{ fontSize: 12 }}>
                {t("chancellor.coordinatorMachine")}
                <select
                  className="field sm"
                  style={{ marginLeft: 6 }}
                  value={config.coordinatorMachineId}
                  onChange={(e) => void saveConfig({ ...config, coordinatorMachineId: e.target.value } as ChancellorConfig)}
                >
                  <option value="">—</option>
                  {st.machines.map((m) => (
                    <option key={m.machineId} value={m.machineId}>{m.machineName}</option>
                  ))}
                </select>
              </label>
              <label style={{ fontSize: 12 }}>
                {t("chancellor.coordinatorAgent")}
                <select
                  className="field sm"
                  style={{ marginLeft: 6 }}
                  value={config.coordinatorAgent}
                  onChange={(e) => void saveConfig({ ...config, coordinatorAgent: e.target.value } as ChancellorConfig)}
                >
                  <option value="">—</option>
                  {codingAgentIds.map((ag) => (
                    <option key={ag} value={ag}>{codingAgentShort(ag)}</option>
                  ))}
                </select>
              </label>
              <label style={{ fontSize: 12 }}>
                {t("chancellor.maxConcurrent")}
                <input
                  type="number"
                  className="field sm"
                  style={{ width: 64, marginLeft: 6 }}
                  min={1}
                  max={12}
                  value={config.maxConcurrent}
                  onChange={(e) => void saveConfig({ ...config, maxConcurrent: Number(e.target.value) || 3 } as ChancellorConfig)}
                />
              </label>
            </div>
            <div style={{ fontSize: 12 }}>
              <b>{t("chancellor.allowedEngines")}</b>
              <div className="ws-row" style={{ marginTop: 4 }}>
                {codingAgentIds.slice(0, 12).map((ag) => (
                  <label key={ag} className="ws-row" style={{ fontSize: 11.5 }}>
                    <input
                      type="checkbox"
                      checked={config.allowedEngines.length === 0 || config.allowedEngines.includes(ag)}
                      onChange={() => toggleAllowedEngine(ag)}
                    />
                    {codingAgentShort(ag)}
                  </label>
                ))}
              </div>
            </div>
            {config.roleTemplates.length > 0 && (
              <div className="ws-row">
                <b style={{ fontSize: 12 }}>{t("chancellor.roleTemplates")}:</b>
                {config.roleTemplates.map((rt) => (
                  <span key={rt.role} className="ws-badge" title={rt.promptHint}>{rt.label}</span>
                ))}
              </div>
            )}
          </section>
        )}

        <section className="ws-card">
          <div className="ws-row">
            <input
              className="field sm"
              style={{ width: 200 }}
              value={goalTitle}
              placeholder={t("chancellor.goalTitle")}
              onChange={(e) => setGoalTitle(e.target.value)}
            />
            <input
              className="field sm"
              style={{ flex: 1 }}
              value={goalBrief}
              placeholder={t("chancellor.goalBrief")}
              onChange={(e) => setGoalBrief(e.target.value)}
            />
            <button type="button" className="btn sm primary" disabled={!goalBrief.trim()} onClick={() => void launchGoal()}>
              {t("chancellor.startGoal")}
            </button>
          </div>
          {goals.length > 0 && (
            <div className="ws-row">
              <select className="field sm" value={activeGoalId} onChange={(e) => setActiveGoalId(e.target.value)}>
                <option value="">{t("chancellor.allGoals")}</option>
                {goals.map((g) => (
                  <option key={g.goalId} value={g.goalId}>{g.title}</option>
                ))}
              </select>
              <input
                className="field sm"
                style={{ flex: 1 }}
                value={injectText}
                placeholder={t("chancellor.injectPlaceholder")}
                onChange={(e) => setInjectText(e.target.value)}
              />
              <button type="button" className="btn sm" disabled={!activeGoalId || !injectText.trim()} onClick={() => void injectContext()}>
                {t("chancellor.injectContext")}
              </button>
            </div>
          )}
        </section>

        <section className="ws-card">
          <div className="ws-row">
            <input
              className="field sm"
              style={{ width: 180 }}
              value={newTicketTitle}
              placeholder={t("chancellor.ticketTitle")}
              onChange={(e) => setNewTicketTitle(e.target.value)}
            />
            <input
              className="field sm"
              style={{ flex: 1, minWidth: 160 }}
              value={newTicketDesc}
              placeholder={t("chancellor.ticketDesc")}
              onChange={(e) => setNewTicketDesc(e.target.value)}
            />
            <select className="field sm" value={newTicketMachine} onChange={(e) => setNewTicketMachine(e.target.value)}>
              {st.machines.map((m) => (
                <option key={m.machineId} value={m.machineId}>{m.machineName}</option>
              ))}
            </select>
            <select className="field sm" value={newTicketAgent} onChange={(e) => setNewTicketAgent(e.target.value)}>
              {codingAgentIds.map((ag) => (
                <option key={ag} value={ag}>{codingAgentShort(ag)}</option>
              ))}
            </select>
            {savedAgents.length > 0 && (
              <select className="field sm" value={newTicketSavedAgent} onChange={(e) => setNewTicketSavedAgent(e.target.value)}>
                <option value="">{t("chancellor.noSavedAgent")}</option>
                {savedAgents.map((sa) => (
                  <option key={sa.personaId} value={sa.personaId}>{sa.name}</option>
                ))}
              </select>
            )}
            <button type="button" className="btn sm primary" disabled={!newTicketTitle.trim()} onClick={() => void addTicket()}>
              <Icon name="plus" className="sm" />
              {t("chancellor.addTicket")}
            </button>
          </div>
        </section>

        <section className="ch-cols">
          {ticketColumns.map((col) => {
            const list = visibleTickets.filter((tk) => tk.state === col.state);
            return (
              <div key={col.key} className="ch-col">
                <div className="ch-col-h">
                  <span>{t(`chancellor.state.${col.key}`)}</span>
                  <span className={`ws-badge ${col.cls}`}>{list.length}</span>
                </div>
                {list.map((tk) => (
                  <div key={tk.ticketId} className="ch-ticket">
                    <b>{tk.title}</b>
                    {tk.description && <div className="ws-head-sub">{tk.description}</div>}
                    <div className="ws-row">
                      <span className="ws-badge">{codingAgentShort(tk.assigneeAgent || "claude")}</span>
                      {tk.paused && <span className="ws-badge warn">{t("chancellor.paused")}</span>}
                      {tk.waitReason && <span className="ws-badge warn">{tk.waitReason}</span>}
                    </div>
                    {tk.resultSummary && <div style={{ fontSize: 11.5 }}>{tk.resultSummary.slice(0, 180)}</div>}
                    <div className="ws-row">
                      {tk.state === TicketState.QUEUED && !tk.approved && (
                        <button type="button" className="btn sm primary" onClick={() => void approveTicket(tk.ticketId)}>
                          {t("chancellor.approveDispatch")}
                        </button>
                      )}
                      {tk.state === TicketState.RUNNING && (
                        <button type="button" className="btn sm" onClick={() => void ticketAction(tk.ticketId, "pause")}>
                          {t("chancellor.pause")}
                        </button>
                      )}
                      {tk.state === TicketState.WAITING && (
                        <button type="button" className="btn sm" onClick={() => void ticketAction(tk.ticketId, "resume")}>
                          {t("chancellor.resume")}
                        </button>
                      )}
                      {tk.state === TicketState.PENDING_REVIEW && (
                        <button type="button" className="btn sm primary" onClick={() => void ticketAction(tk.ticketId, "approve_review")}>
                          {t("chancellor.approveDone")}
                        </button>
                      )}
                      {tk.state !== TicketState.DONE && tk.state !== TicketState.CANCELLED && (
                        <button type="button" className="btn sm" onClick={() => void ticketAction(tk.ticketId, "cancel")}>
                          {t("chancellor.cancel")}
                        </button>
                      )}
                      {tk.workerSessionId && (
                        <button
                          type="button"
                          className="link sm"
                          onClick={() => st.set({ selection: { kind: "session", id: tk.workerSessionId } })}
                        >
                          {t("chancellor.openWorker")}
                        </button>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            );
          })}
        </section>
      </div>
    </div>
  );
}
