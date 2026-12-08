import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { codingAgentShort, displayTitle } from "@aide/core";
import type { Persona } from "@aide/proto/identity";
import {
  WorkflowEdgeKind,
  WorkflowMergePolicy,
  WorkflowNodeState,
  WorkflowRunState,
  WorkflowTriggerMode,
  type Workflow,
  type WorkflowEdge,
  type WorkflowNode,
  type WorkflowPermissionIssue,
  type WorkflowRun,
} from "@aide/proto/local";
import { AgentLogo } from "@aide/ui";
import { local } from "../api";
import { Icon } from "../icons";
import { errorText, useStore } from "../store";
import "../workspaces.css";

function nodeStateClass(s?: WorkflowNodeState): string {
  switch (s) {
    case WorkflowNodeState.RUNNING: return "running";
    case WorkflowNodeState.DONE: return "done";
    case WorkflowNodeState.FAILED: return "failed";
    case WorkflowNodeState.DISCONNECTED: return "disconnected";
    case WorkflowNodeState.BLOCKED: return "blocked";
    default: return "";
  }
}

function edgeKindLabel(k: WorkflowEdgeKind): string {
  switch (k) {
    case WorkflowEdgeKind.BROADCAST: return "Broadcast";
    case WorkflowEdgeKind.MERGE: return "Merge";
    case WorkflowEdgeKind.REVIEW_LOOP: return "Review Loop";
    default: return "Handoff";
  }
}

/**
 * Team work visual workflow canvas (工单 #260 Phase 1 & Phase 2).
 * Cross-machine orchestration runs strictly over Aide's self-hosted relay.
 */
export function TeamworkPage() {
  const { t } = useTranslation("common");
  const st = useStore();
  const [workflows, setWorkflows] = useState<Workflow[]>([]);
  const [activeId, setActiveId] = useState("");
  const [draft, setDraft] = useState<Workflow | null>(null);
  const [runs, setRuns] = useState<WorkflowRun[]>([]);
  const [missingPerms, setMissingPerms] = useState<WorkflowPermissionIssue[]>([]);
  const [savedAgents, setSavedAgents] = useState<Persona[]>([]);
  const [brief, setBrief] = useState("");
  const [selectedNodeId, setSelectedNodeId] = useState("");
  const [connectFrom, setConnectFrom] = useState("");
  const [edgeKind, setEdgeKind] = useState<WorkflowEdgeKind>(WorkflowEdgeKind.HANDOFF);
  const [mergePolicy, setMergePolicy] = useState<WorkflowMergePolicy>(WorkflowMergePolicy.ALL);
  const [triggerMode, setTriggerMode] = useState<WorkflowTriggerMode>(WorkflowTriggerMode.MANUAL);
  const [handoffPrompt, setHandoffPrompt] = useState("");
  const [maxIter, setMaxIter] = useState(3);
  // Phase 2 Bot-assisted editing state (modifies cards/edges ONLY, never auto-runs).
  const [assistOpen, setAssistOpen] = useState(false);
  const [assistText, setAssistText] = useState("");
  const [assistBusy, setAssistBusy] = useState(false);
  const [assistProposal, setAssistProposal] = useState<{ workflow: Workflow; explanation: string } | null>(null);
  const dragRef = useRef<{ nodeId: string; offsetX: number; offsetY: number } | null>(null);

  const loadAll = useCallback(async () => {
    try {
      const [wfRes, pRes] = await Promise.all([
        local.listWorkflows({}),
        local.listPersonas({}).catch(() => ({ personas: [] as Persona[] })),
      ]);
      setWorkflows(wfRes.workflows);
      setSavedAgents(pRes.personas);
      if (!activeId && wfRes.workflows.length > 0) {
        const first = wfRes.workflows[0];
        setActiveId(first.workflowId);
        setDraft(first);
      }
    } catch (e) {
      st.show(errorText(e));
    }
  }, [activeId, st]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const refreshRunsAndPerms = useCallback(async (wf: Workflow | null) => {
    if (!wf) return;
    try {
      const [rRes, pRes] = await Promise.all([
        wf.workflowId ? local.listWorkflowRuns({ workflowId: wf.workflowId, limit: 5 }) : Promise.resolve({ runs: [] }),
        local.checkWorkflowPermissions({ workflow: wf }),
      ]);
      setRuns(rRes.runs);
      setMissingPerms(pRes.missing);
    } catch {
      // Non-fatal refresh.
    }
  }, []);

  useEffect(() => {
    void refreshRunsAndPerms(draft);
    const id = setInterval(() => void refreshRunsAndPerms(draft), 2500);
    return () => clearInterval(id);
  }, [draft, refreshRunsAndPerms]);

  const latestRun = runs[0];
  const nodeRunMap = useMemo(() => {
    const m = new Map<string, WorkflowRun["nodes"][number]>();
    for (const nr of latestRun?.nodes ?? []) m.set(nr.nodeId, nr);
    return m;
  }, [latestRun]);

  const permByEdge = useMemo(() => {
    const m = new Map<string, WorkflowPermissionIssue>();
    for (const p of missingPerms) m.set(p.edgeId, p);
    return m;
  }, [missingPerms]);

  const createNewWorkflow = () => {
    const blank = {
      workflowId: "",
      name: t("teamwork.untitled"),
      description: "",
      nodes: [],
      edges: [],
      lastRunId: "",
      watchActive: false,
    } as unknown as Workflow;
    setActiveId("");
    setDraft(blank);
    setRuns([]);
    setMissingPerms([]);
  };

  const addNodeFromBot = (machineId: string, agent: string, projectId: string, label: string, savedAgentId = "", sessionId = "") => {
    const base = draft ?? ({
      workflowId: "",
      name: t("teamwork.untitled"),
      description: "",
      nodes: [],
      edges: [],
      lastRunId: "",
      watchActive: false,
    } as unknown as Workflow);
    const idx = base.nodes.length;
    const node = {
      nodeId: `node_${Date.now().toString(36)}_${idx}`,
      label,
      roleTemplate: "",
      machineId,
      botKey: machineId && agent ? `m:${machineId}/${agent}` : "",
      agent,
      model: "",
      projectId,
      sessionId,
      savedAgentId,
      promptPrefix: "",
      x: 60 + (idx % 4) * 260,
      y: 60 + Math.floor(idx / 4) * 180,
    } as unknown as WorkflowNode;
    setDraft({ ...base, nodes: [...base.nodes, node] } as Workflow);
  };

  const addEdge = (fromNodeId: string, toNodeId: string) => {
    if (!draft || fromNodeId === toNodeId) return;
    const edge = {
      edgeId: `edge_${Date.now().toString(36)}`,
      fromNodeId,
      toNodeId,
      kind: edgeKind,
      mergePolicy: edgeKind === WorkflowEdgeKind.MERGE ? mergePolicy : WorkflowMergePolicy.UNSPECIFIED,
      handoffPrompt,
      maxIterations: edgeKind === WorkflowEdgeKind.REVIEW_LOOP ? maxIter : 0,
      triggerMode,
      passKeyword: edgeKind === WorkflowEdgeKind.REVIEW_LOOP ? "APPROVED" : "",
    } as unknown as WorkflowEdge;
    setDraft({ ...draft, edges: [...draft.edges, edge] } as Workflow);
    setConnectFrom("");
  };

  const removeNode = (nodeId: string) => {
    if (!draft) return;
    setDraft({
      ...draft,
      nodes: draft.nodes.filter((n) => n.nodeId !== nodeId),
      edges: draft.edges.filter((e) => e.fromNodeId !== nodeId && e.toNodeId !== nodeId),
    } as Workflow);
    if (selectedNodeId === nodeId) setSelectedNodeId("");
  };

  const removeEdge = (edgeId: string) => {
    if (!draft) return;
    setDraft({ ...draft, edges: draft.edges.filter((e) => e.edgeId !== edgeId) } as Workflow);
  };

  const saveWorkflow = async (): Promise<Workflow | null> => {
    if (!draft) return null;
    try {
      const saved = await local.saveWorkflow({ workflow: draft });
      setDraft(saved);
      setActiveId(saved.workflowId);
      await loadAll();
      await refreshRunsAndPerms(saved);
      st.show(t("teamwork.saved"));
      return saved;
    } catch (e) {
      st.show(errorText(e));
      return null;
    }
  };

  const runWorkflow = async () => {
    const saved = await saveWorkflow();
    if (!saved) return;
    try {
      const run = await local.startWorkflowRun({ workflowId: saved.workflowId, brief });
      setRuns((prev) => [run, ...prev]);
      st.show(t("teamwork.started"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const stopWorkflow = async () => {
    if (!latestRun) return;
    try {
      const stopped = await local.stopWorkflowRun({ runId: latestRun.runId });
      setRuns((prev) => [stopped, ...prev.filter((r) => r.runId !== stopped.runId)]);
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const toggleWatch = async () => {
    const saved = await saveWorkflow();
    if (!saved) return;
    try {
      const updated = await local.setWorkflowWatch({ workflowId: saved.workflowId, active: !saved.watchActive });
      setDraft(updated);
      st.show(updated.watchActive ? t("teamwork.watchOn") : t("teamwork.watchOff"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const enableEdgePermission = async (issue: WorkflowPermissionIssue) => {
    try {
      await local.setBotDirections({
        enable: [{ fromBotKey: issue.fromBotKey, toBotKey: issue.toBotKey }],
      });
      await refreshRunsAndPerms(draft);
      st.show(t("botComms.directionEnabled"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const runAssistEdit = async () => {
    if (!draft || !assistText.trim()) return;
    setAssistBusy(true);
    try {
      const firstMachine = st.machines.find((m) => m.online || m.local);
      const res = await local.assistWorkflowEdit({
        workflowId: draft.workflowId,
        current: draft,
        instruction: assistText,
        machineId: firstMachine?.machineId ?? "",
        agent: firstMachine?.status?.agents.find((a) => a.available)?.name ?? "claude",
      });
      if (res.proposed) {
        setAssistProposal({ workflow: res.proposed, explanation: res.explanation });
      }
    } catch (e) {
      st.show(errorText(e));
    } finally {
      setAssistBusy(false);
    }
  };

  const onNodeMouseDown = (e: React.MouseEvent, node: WorkflowNode) => {
    if ((e.target as HTMLElement).closest("button")) return;
    dragRef.current = { nodeId: node.nodeId, offsetX: e.clientX - node.x, offsetY: e.clientY - node.y };
    setSelectedNodeId(node.nodeId);
  };

  const onCanvasMouseMove = (e: React.MouseEvent) => {
    const d = dragRef.current;
    if (!d || !draft) return;
    const x = Math.max(12, e.clientX - d.offsetX);
    const y = Math.max(12, e.clientY - d.offsetY);
    setDraft({
      ...draft,
      nodes: draft.nodes.map((n) => (n.nodeId === d.nodeId ? { ...n, x, y } : n)),
    } as Workflow);
  };

  const onCanvasMouseUp = () => {
    dragRef.current = null;
  };

  const isRunning = latestRun?.state === WorkflowRunState.RUNNING;

  return (
    <div className="ws-page">
      <header className="ws-head">
        <div>
          <h1>
            <Icon name="branch" className="sm" />
            {t("teamwork.title")}
          </h1>
          <div className="ws-head-sub">{t("teamwork.subtitle")}</div>
        </div>
        <div className="ws-head-acts">
          <select
            className="field sm"
            aria-label={t("teamwork.selectWorkflow")}
            value={activeId}
            onChange={(e) => {
              const found = workflows.find((w) => w.workflowId === e.target.value);
              if (found) {
                setActiveId(found.workflowId);
                setDraft(found);
              }
            }}
          >
            {workflows.length === 0 && <option value="">{t("teamwork.none")}</option>}
            {workflows.map((w) => (
              <option key={w.workflowId} value={w.workflowId}>{w.name}</option>
            ))}
          </select>
          <button type="button" className="btn sm" onClick={createNewWorkflow}>
            <Icon name="plus" className="sm" />
            {t("teamwork.new")}
          </button>
          <button type="button" className="btn sm" onClick={() => setAssistOpen((x) => !x)}>
            <Icon name="sparkle" className="sm" />
            {t("teamwork.assistEdit")}
          </button>
          <button type="button" className="btn sm" onClick={() => void toggleWatch()} disabled={!draft}>
            {draft?.watchActive ? t("teamwork.watchActive") : t("teamwork.enableWatch")}
          </button>
          <button type="button" className="btn sm" onClick={() => void saveWorkflow()} disabled={!draft}>
            {t("teamwork.save")}
          </button>
          {isRunning ? (
            <button type="button" className="btn sm" onClick={() => void stopWorkflow()}>
              <Icon name="stop" className="sm" />
              {t("teamwork.stop")}
            </button>
          ) : (
            <button type="button" className="btn sm primary" onClick={() => void runWorkflow()} disabled={!draft || draft.nodes.length === 0}>
              <Icon name="bolt" className="sm" />
              {t("teamwork.run")}
            </button>
          )}
        </div>
      </header>

      <div className="ws-split">
        <aside className="ws-side">
          <div style={{ fontSize: 12, fontWeight: 600 }}>{t("teamwork.addFromSessions")}</div>
          {st.sessions.slice(0, 10).map((s) => (
            <button
              key={s.sessionId}
              type="button"
              className="btn sm"
              style={{ justifyContent: "flex-start" }}
              onClick={() => addNodeFromBot(s.machineId, s.agent, s.projectId, displayTitle(s), "", s.sessionId)}
            >
              <AgentLogo agent={s.agent} size={14} />
              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {displayTitle(s)}
              </span>
            </button>
          ))}

          <div style={{ fontSize: 12, fontWeight: 600, marginTop: 8 }}>{t("teamwork.addFromBots")}</div>
          {st.machines.flatMap((m) =>
            (m.status?.agents ?? [])
              .filter((a) => a.available)
              .map((a) => {
                const proj = st.projects.find((p) => p.machineId === m.machineId);
                return (
                  <button
                    key={`${m.machineId}:${a.name}`}
                    type="button"
                    className="btn sm"
                    style={{ justifyContent: "flex-start" }}
                    onClick={() =>
                      addNodeFromBot(
                        m.machineId,
                        a.name,
                        proj?.projectId ?? "",
                        `${codingAgentShort(a.name)} · ${m.machineName}`,
                      )
                    }
                  >
                    <AgentLogo agent={a.name} size={14} />
                    <span>{codingAgentShort(a.name)} · {m.machineName}</span>
                  </button>
                );
              }),
          )}

          {savedAgents.length > 0 && (
            <>
              <div style={{ fontSize: 12, fontWeight: 600, marginTop: 8 }}>{t("teamwork.savedAgents")}</div>
              {savedAgents.map((sa) => (
                <button
                  key={sa.personaId}
                  type="button"
                  className="btn sm"
                  style={{ justifyContent: "flex-start" }}
                  onClick={() => addNodeFromBot(sa.machineId, sa.agent, sa.projectId, sa.name, sa.personaId)}
                >
                  <AgentLogo agent={sa.agent} size={14} />
                  <span>{sa.name}</span>
                </button>
              ))}
            </>
          )}
        </aside>

        <div className="ws-main">
          {draft && (
            <div style={{ padding: "10px 14px", borderBottom: "1px solid var(--border)", display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
              <input
                className="field sm"
                style={{ width: 180 }}
                value={draft.name}
                placeholder={t("teamwork.namePlaceholder")}
                onChange={(e) => setDraft({ ...draft, name: e.target.value } as Workflow)}
              />
              <input
                className="field sm"
                style={{ flex: 1, minWidth: 200 }}
                value={brief}
                placeholder={t("teamwork.briefPlaceholder")}
                onChange={(e) => setBrief(e.target.value)}
              />
              <select className="field sm" value={edgeKind} onChange={(e) => setEdgeKind(Number(e.target.value))}>
                <option value={WorkflowEdgeKind.HANDOFF}>Handoff</option>
                <option value={WorkflowEdgeKind.BROADCAST}>Broadcast</option>
                <option value={WorkflowEdgeKind.MERGE}>Merge</option>
                <option value={WorkflowEdgeKind.REVIEW_LOOP}>Review Loop</option>
              </select>
              {edgeKind === WorkflowEdgeKind.MERGE && (
                <select className="field sm" value={mergePolicy} onChange={(e) => setMergePolicy(Number(e.target.value))}>
                  <option value={WorkflowMergePolicy.ALL}>All</option>
                  <option value={WorkflowMergePolicy.ANY}>Any</option>
                </select>
              )}
              {edgeKind === WorkflowEdgeKind.REVIEW_LOOP && (
                <input
                  type="number"
                  className="field sm"
                  style={{ width: 64 }}
                  min={1}
                  max={10}
                  value={maxIter}
                  onChange={(e) => setMaxIter(Number(e.target.value) || 3)}
                />
              )}
              <select className="field sm" value={triggerMode} onChange={(e) => setTriggerMode(Number(e.target.value))}>
                <option value={WorkflowTriggerMode.MANUAL}>Manual</option>
                <option value={WorkflowTriggerMode.WATCH}>Watch</option>
              </select>
              <input
                className="field sm"
                style={{ width: 180 }}
                value={handoffPrompt}
                placeholder={t("teamwork.handoffPrompt")}
                onChange={(e) => setHandoffPrompt(e.target.value)}
              />
            </div>
          )}

          {assistOpen && (
            <div style={{ padding: "10px 14px", borderBottom: "1px solid var(--border)", background: "var(--surface)", display: "flex", flexDirection: "column", gap: 8 }}>
              <div className="ws-row">
                <input
                  className="field sm"
                  style={{ flex: 1 }}
                  value={assistText}
                  placeholder={t("teamwork.assistPlaceholder")}
                  onChange={(e) => setAssistText(e.target.value)}
                />
                <button type="button" className="btn sm primary" disabled={assistBusy || !assistText.trim()} onClick={() => void runAssistEdit()}>
                  {assistBusy ? t("teamwork.assisting") : t("teamwork.assistPropose")}
                </button>
              </div>
              {assistProposal && (
                <div className="ws-card">
                  <div style={{ fontSize: 12 }}>{assistProposal.explanation}</div>
                  <div className="ws-row">
                    <span className="ws-head-sub">
                      {t("teamwork.assistSummary", {
                        nodes: assistProposal.workflow.nodes.length,
                        edges: assistProposal.workflow.edges.length,
                      })}
                    </span>
                    <button
                      type="button"
                      className="btn sm primary"
                      onClick={() => {
                        setDraft(assistProposal.workflow);
                        setAssistProposal(null);
                        st.show(t("teamwork.assistApplied"));
                      }}
                    >
                      {t("teamwork.applyDraftOnly")}
                    </button>
                    <button type="button" className="btn sm" onClick={() => setAssistProposal(null)}>
                      {t("teamwork.dismiss")}
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}

          <div
            className="tw-canvas-wrap"
            onMouseMove={onCanvasMouseMove}
            onMouseUp={onCanvasMouseUp}
            onMouseLeave={onCanvasMouseUp}
          >
            <div className="tw-canvas">
              <svg className="tw-svg" aria-hidden="true">
                {(draft?.edges ?? []).map((e) => {
                  const from = draft?.nodes.find((n) => n.nodeId === e.fromNodeId);
                  const to = draft?.nodes.find((n) => n.nodeId === e.toNodeId);
                  if (!from || !to) return null;
                  const x1 = from.x + 220;
                  const y1 = from.y + 42;
                  const x2 = to.x;
                  const y2 = to.y + 42;
                  const blocked = permByEdge.has(e.edgeId);
                  return (
                    <g key={e.edgeId}>
                      <path
                        d={`M ${x1} ${y1} C ${x1 + 60} ${y1}, ${x2 - 60} ${y2}, ${x2} ${y2}`}
                        fill="none"
                        stroke={blocked ? "#f59e0b" : "var(--accent, #3478f6)"}
                        strokeWidth={blocked ? 2.5 : 2}
                        strokeDasharray={e.triggerMode === WorkflowTriggerMode.WATCH ? "6 4" : undefined}
                      />
                    </g>
                  );
                })}
              </svg>

              {(draft?.nodes ?? []).map((n) => {
                const nr = nodeRunMap.get(n.nodeId);
                const stateCls = nodeStateClass(nr?.state);
                const machineName = st.machines.find((m) => m.machineId === n.machineId)?.machineName ?? n.machineId;
                return (
                  <div
                    key={n.nodeId}
                    className={`tw-node ${selectedNodeId === n.nodeId ? "sel" : ""} ${stateCls}`}
                    style={{ left: n.x, top: n.y }}
                    onMouseDown={(ev) => onNodeMouseDown(ev, n)}
                  >
                    <div className="tw-node-h">
                      <AgentLogo agent={n.agent || "claude"} size={16} />
                      <span style={{ flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{n.label}</span>
                      <button type="button" className="tb" onClick={() => removeNode(n.nodeId)} aria-label={t("teamwork.removeNode")}>
                        <Icon name="x" className="sm" />
                      </button>
                    </div>
                    <div className="tw-node-sub">
                      {codingAgentShort(n.agent || "claude")} · {machineName}
                      {n.sessionId ? ` · ${t("teamwork.reuseSession")}` : ""}
                    </div>
                    <div className="ws-row">
                      {connectFrom === n.nodeId ? (
                        <button type="button" className="btn sm" onClick={() => setConnectFrom("")}>
                          {t("teamwork.cancelConnect")}
                        </button>
                      ) : connectFrom ? (
                        <button type="button" className="btn sm primary" onClick={() => addEdge(connectFrom, n.nodeId)}>
                          {t("teamwork.connectHere")}
                        </button>
                      ) : (
                        <button type="button" className="btn sm" onClick={() => setConnectFrom(n.nodeId)}>
                          {t("teamwork.connectOut")}
                        </button>
                      )}
                      {nr?.sessionId && (
                        <button
                          type="button"
                          className="link sm"
                          onClick={() => st.set({ selection: { kind: "session", id: nr.sessionId } })}
                        >
                          {t("botComms.openSession")}
                        </button>
                      )}
                    </div>
                    {nr?.error && <div className="ws-badge err">{nr.error}</div>}
                  </div>
                );
              })}
            </div>
          </div>

          {(draft?.edges.length ?? 0) > 0 && (
            <div style={{ padding: "8px 14px", borderTop: "1px solid var(--border)", maxHeight: 160, overflow: "auto" }}>
              <div className="tw-edge-list">
                {draft!.edges.map((e) => {
                  const from = draft!.nodes.find((n) => n.nodeId === e.fromNodeId);
                  const to = draft!.nodes.find((n) => n.nodeId === e.toNodeId);
                  const perm = permByEdge.get(e.edgeId);
                  return (
                    <div key={e.edgeId} className={`tw-edge-row ${perm ? "blocked" : ""}`}>
                      <b>{from?.label ?? e.fromNodeId}</b>
                      <span>→</span>
                      <b>{to?.label ?? e.toNodeId}</b>
                      <span className="ws-badge">{edgeKindLabel(e.kind)}</span>
                      <span className="ws-badge">{e.triggerMode === WorkflowTriggerMode.WATCH ? "Watch" : "Manual"}</span>
                      {e.handoffPrompt && <span className="ws-head-sub">"{e.handoffPrompt}"</span>}
                      {perm && (
                        <>
                          <span className="ws-badge warn">{t("teamwork.missingPerm")}</span>
                          <button type="button" className="btn sm primary" onClick={() => void enableEdgePermission(perm)}>
                            {t("teamwork.enableDirectionNow")}
                          </button>
                        </>
                      )}
                      <button type="button" className="tb" style={{ marginLeft: "auto" }} onClick={() => removeEdge(e.edgeId)}>
                        <Icon name="trash" className="sm" />
                      </button>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
