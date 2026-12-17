import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { agoText, codingAgentTitle, dateOf, durationText } from "@aide/core";
import type { CLISessionEntry } from "@aide/proto/local";
import type { AccountSwitchRecord, QuotaRecoveryPolicy } from "@aide/proto/machine";
import { local } from "../api";
import { Icon } from "../icons";
import { Check, Picker } from "../Picker";
import { usageWindow } from "../plainWords";
import { joinFallback, splitFallback, toggleFallback } from "../quotaFallback";
import { shortUsageGroup } from "../composerTelemetry";
import { errorText, useNow, useStore } from "../store";
import { i18n } from "../../../shared/i18n";
import { SRow, Switch } from "./common";

/** A usage window in words: its group of models, if any, and its length (工单 #291 #65). */
function windowName(label: string, key: string): string {
  const w = usageWindow(key);
  const name = i18n.t(`common:usageWindow.${w.key}`, { count: w.count, model: w.model });
  return [shortUsageGroup(label), name].filter(Boolean).join(" ");
}

/**
 * Quota exhaustion recovery policy + account switch audit log (#265) and
 * Terminal CLI session discovery & import (#266) inside General settings.
 * open "quota/<machine>/<agent>": opened from a session's quota failure to
 * turn its auto-resume on (工单 #293), on that machine's agent, in view.
 */
export function QuotaAndCliSection({ open = "" }: { open?: string }) {
  const { t } = useTranslation("settings");
  const st = useStore();
  const now = useNow(30_000);
  const onlineMachines = useMemo(
    () => st.machines.filter((m) => m.online || m.local),
    [st.machines],
  );
  const [, openMachine = "", openAgent = ""] = open.startsWith("quota/") ? open.split("/") : [];
  const section = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (open.startsWith("quota")) section.current?.scrollIntoView({ block: "start" });
  }, [open]);
  const [machineId, setMachineId] = useState(() => openMachine || (onlineMachines.find((m) => m.local)?.machineId ?? onlineMachines[0]?.machineId ?? ""));
  useEffect(() => {
    if (!machineId && onlineMachines[0]) setMachineId(onlineMachines[0].machineId);
  }, [machineId, onlineMachines]);

  const machine = st.machines.find((m) => m.machineId === machineId);
  const agents = useMemo(
    () => (machine?.status?.agents ?? []).filter((a) => a.available),
    [machine],
  );
  const [agent, setAgent] = useState(openAgent);
  // No coding agent on the machine: none chosen, nothing made up (工单 #291 #67).
  useEffect(() => {
    if (!agent || !agents.some((a) => a.name === agent)) {
      // The agent a session's failure opened this on waits for its machine's agents to be read (工单 #293).
      if (agent !== "" && agent === openAgent && !machine?.status) return;
      setAgent(agents[0]?.name ?? "");
    }
  }, [agent, agents]);

  const currentAgentStatus = agents.find((a) => a.name === agent);
  const windows = currentAgentStatus?.usage?.windows ?? [];

  const [policy, setPolicy] = useState<QuotaRecoveryPolicy | null>(null);
  // Which machine and agent the policy shown was read for: until it is, its switches wait (工单 #291 #67).
  const [readFor, setReadFor] = useState("");
  const ready = readFor !== "" && readFor === `${machineId}/${agent}`;
  // The fallback engines: picked from this machine's other agents, in order; any other typed by its id.
  const othersKey = agents.filter((a) => a.name !== agent).map((a) => a.name).join(",");
  const others = useMemo(() => (othersKey ? othersKey.split(",") : []), [othersKey]);
  const [fallbackIds, setFallbackIds] = useState<readonly string[]>([]);
  const [fallbackPicked, setFallbackPicked] = useState<string[]>([]);
  const [fallbackInput, setFallbackInput] = useState("");
  // The policy's engines as read, shown as picked chips and typed ids.
  useEffect(() => {
    const f = splitFallback(fallbackIds, new Set(others));
    setFallbackPicked(f.picked);
    setFallbackInput(f.other);
  }, [fallbackIds, others]);
  const [riskAck, setRiskAck] = useState(false);
  const [switchLogs, setSwitchLogs] = useState<AccountSwitchRecord[]>([]);
  const [quotaErr, setQuotaErr] = useState("");
  const [savingPolicy, setSavingPolicy] = useState(false);

  const loadQuota = useCallback(() => {
    setReadFor("");
    if (!machineId || !agent) return;
    setQuotaErr("");
    Promise.all([
      local.getQuotaRecoveryPolicy({ machineId, agent }),
      local.listAccountSwitchLog({ machineId, agent, limit: 20 }),
    ]).then(
      ([polRes, logRes]) => {
        const p = polRes.policies.find((x) => x.agent === agent) ?? polRes.policies[0] ?? null;
        setPolicy(p);
        setFallbackIds(p?.fallbackAgents ?? []);
        setRiskAck(Boolean(p?.autoSwitchRiskAcknowledged));
        setSwitchLogs(logRes.records);
        setReadFor(`${machineId}/${agent}`);
      },
      (e) => setQuotaErr(errorText(e)),
    );
  }, [machineId, agent]);

  useEffect(() => {
    loadQuota();
  }, [loadQuota]);

  const savePolicy = async (patch: Partial<{
    autoResumeOnReset: boolean;
    autoHandoffFallback: boolean;
    fallbackAgents: string[];
    autoSwitchAccount: boolean;
    autoSwitchRiskAcknowledged: boolean;
  }>) => {
    if (!machineId || !agent || !ready || savingPolicy) return;
    setSavingPolicy(true);
    setQuotaErr("");
    try {
      const next = {
        agent,
        autoResumeOnReset: patch.autoResumeOnReset ?? policy?.autoResumeOnReset ?? false,
        autoHandoffFallback: patch.autoHandoffFallback ?? policy?.autoHandoffFallback ?? false,
        fallbackAgents: patch.fallbackAgents ?? joinFallback(fallbackPicked, fallbackInput, agent),
        autoSwitchAccount: patch.autoSwitchAccount ?? policy?.autoSwitchAccount ?? false,
        autoSwitchRiskAcknowledged: patch.autoSwitchRiskAcknowledged ?? riskAck,
      };
      const res = await local.setQuotaRecoveryPolicy({ machineId, policy: next });
      if (res.policy) {
        setPolicy(res.policy);
        setFallbackIds(res.policy.fallbackAgents);
        setRiskAck(res.policy.autoSwitchRiskAcknowledged);
      }
      st.show(t("quota.saved"));
    } catch (e) {
      setQuotaErr(errorText(e));
    } finally {
      setSavingPolicy(false);
    }
  };

  // #266 CLI Session Import state
  const [cliSessions, setCliSessions] = useState<CLISessionEntry[]>([]);
  const [cliLoading, setCliLoading] = useState(false);
  const [cliErr, setCliErr] = useState("");
  const [importingId, setImportingId] = useState("");

  const loadCli = useCallback(() => {
    setCliLoading(true);
    setCliErr("");
    local
      .listCLISessions({ machineId, agent: "" })
      .then((r) => setCliSessions(r.sessions), (e) => setCliErr(errorText(e)))
      .finally(() => setCliLoading(false));
  }, [machineId]);

  useEffect(() => {
    if (machineId) loadCli();
  }, [machineId, loadCli]);

  const importCli = async (entry: CLISessionEntry) => {
    const s = entry.session;
    if (!s || importingId) return;
    setImportingId(s.sessionId);
    try {
      const res = await local.importCLISession({
        machineId: entry.machineId,
        agent: s.agent,
        sessionId: s.sessionId,
        projectId: s.projectId,
        prompt: "",
        idempotencyKey: crypto.randomUUID(),
      });
      st.show(t("cliImport.imported", { title: s.title || s.sessionId.slice(0, 8) }));
      loadCli();
      if (res.session) window.aide?.showInMain({ session: res.session.sessionId });
    } catch (e) {
      st.fail(e);
    } finally {
      setImportingId("");
    }
  };

  const autoSwitchOn = Boolean(policy?.autoSwitchAccount);

  return (
    <>
      <div ref={section} data-testid="quota-recovery">
        <div className="fhead">
          {t("quota.title")}
          <span className={`quota-switch-pill ${autoSwitchOn ? "on" : "off"}`}>
            {autoSwitchOn ? t("quota.switchStatusOn") : t("quota.switchStatusOff")}
          </span>
        </div>
        <div className="fgroup">
          <SRow title={t("quota.machine")} desc={t("quota.machineDesc")}>
            <Picker
              className="quota-pick"
              label={t("quota.machine")}
              value={machineId}
              onChange={setMachineId}
              options={onlineMachines.map((m) => ({ value: m.machineId, label: m.machineName }))}
            />
          </SRow>
          <SRow title={t("quota.agent")}>
            <Picker
              className="quota-pick"
              label={t("quota.agent")}
              value={agent}
              onChange={setAgent}
              disabled={agents.length === 0}
              placeholder={t("quota.noAgents")}
              options={agents.map((a) => ({ value: a.name, label: codingAgentTitle(a.name) }))}
            />
          </SRow>
          {windows.length > 0 && (
            <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}>
              <div className="fn">{t("quota.burnRate")}</div>
              {windows.map((w) => {
                const etaDate = dateOf(w.estimatedExhaustionAt);
                const resetDate = dateOf(w.resetsAt);
                return (
                  <div key={w.key} className="fdesc" style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                    {/* 窗口说成话，不露原始键名（工单 #291 #65） */}
                    <span>{t("quota.windowLine", { window: windowName(w.label, w.key) })}<b>{Math.round(w.utilization)}%</b></span>
                    <span>
                      {w.burnRatePerHour > 0 ? `${w.burnRatePerHour.toFixed(1)}%/h` : "—"}
                      {etaDate ? ` · ${t("quota.eta", { when: durationText(Math.max(0, etaDate.getTime() - now.getTime())) })}` : ""}
                      {resetDate ? ` · ${t("quota.resets", { when: durationText(Math.max(0, resetDate.getTime() - now.getTime())) })}` : ""}
                    </span>
                  </div>
                );
              })}
            </div>
          )}
          <SRow title={t("quota.waitReset")} desc={t("quota.waitResetDesc")}>
            <Switch
              label={t("quota.waitReset")}
              on={Boolean(policy?.autoResumeOnReset)}
              disabled={!ready || savingPolicy}
              set={(on) => void savePolicy({ autoResumeOnReset: on })}
            />
          </SRow>
          <SRow title={t("quota.fallback")} desc={t("quota.fallbackDesc")}>
            <Switch
              label={t("quota.fallback")}
              on={Boolean(policy?.autoHandoffFallback)}
              disabled={!ready || savingPolicy}
              set={(on) => void savePolicy({ autoHandoffFallback: on })}
            />
          </SRow>
          <div className="frow">
            <div className="ft">
              <div className="fn">{t("quota.fallbackOrder")}</div>
              <div className="fdesc">{t("quota.fallbackOrderDesc")}</div>
            </div>
            {/* 从这台机器上的其他编码 Agent 里点选，点的先后就是顺位；不在列表里的仍可手填 ID（工单 #291 #67） */}
            <div style={{ display: "flex", flexDirection: "column", alignItems: "flex-end", gap: 6 }}>
              <div className="quota-fallback" role="group" aria-label={t("quota.fallbackOrder")} style={{ display: "flex", flexWrap: "wrap", justifyContent: "flex-end", gap: 6 }}>
                {others.length === 0 && <span className="fdesc">{t("quota.noOtherAgents")}</span>}
                {others.map((id) => {
                  const at = fallbackPicked.indexOf(id);
                  return (
                    <button key={id} type="button" className={`chip ${at >= 0 ? "on" : ""}`} aria-pressed={at >= 0} disabled={!ready} onClick={() => setFallbackPicked(toggleFallback(fallbackPicked, id))}>
                      {at >= 0 ? t("quota.fallbackNth", { n: at + 1, name: codingAgentTitle(id) }) : codingAgentTitle(id)}
                    </button>
                  );
                })}
              </div>
              <div style={{ display: "flex", gap: 6 }}>
                <input
                  className="field mono"
                  style={{ width: 180 }}
                  value={fallbackInput}
                  disabled={!ready}
                  aria-label={t("quota.fallbackOther")}
                  onChange={(e) => setFallbackInput(e.target.value)}
                  placeholder={t("quota.fallbackOther")}
                />
                <button type="button" className="btn sm" disabled={!ready || savingPolicy} onClick={() => void savePolicy({})}>
                  {t("quota.save")}
                </button>
              </div>
            </div>
          </div>
          <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
              <div className="ft">
                <div className="fn">{t("quota.autoSwitch")}</div>
                <div className="fdesc quota-warn">{t("quota.autoSwitchRisk")}</div>
              </div>
              <Switch
                label={t("quota.autoSwitch")}
                on={autoSwitchOn}
                disabled={!ready || savingPolicy || (!autoSwitchOn && !riskAck)}
                set={(on) => void savePolicy({ autoSwitchAccount: on, autoSwitchRiskAcknowledged: on ? true : riskAck })}
              />
            </div>
            <label className="quota-ack">
              <Check
                label={t("quota.autoSwitchAck")}
                on={riskAck}
                set={(nextAck) => {
                  setRiskAck(nextAck);
                  if (!nextAck && autoSwitchOn) {
                    void savePolicy({ autoSwitchAccount: false, autoSwitchRiskAcknowledged: false });
                  }
                }}
              />
              <span>{t("quota.autoSwitchAck")}</span>
            </label>
          </div>
          {quotaErr && <div className="frow"><span className="warn" role="alert">{quotaErr}</span></div>}
          {switchLogs.length > 0 && (
            <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 4 }}>
              <div className="fn">{t("quota.auditLog")}</div>
              {switchLogs.slice(0, 8).map((rec) => (
                <div key={rec.recordId} className="fdesc" style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                  {/* 整句走文案，失败只说「失败」，原始错误放提示里（工单 #291 #65） */}
                  <span title={rec.ok ? undefined : rec.error}>
                    {t(rec.ok ? "quota.logOk" : "quota.logFailed", {
                      agent: codingAgentTitle(rec.agent),
                      from: rec.fromAccount || t("quota.logDefault"),
                      to: rec.toAccount || t("quota.logNext"),
                    })}
                  </span>
                  <span>{dateOf(rec.at) ? agoText(dateOf(rec.at)!, now) : ""}</span>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>

      <div>
        <div className="ops-bar">
          <div className="fhead">{t("cliImport.title")}</div>
          <button type="button" className="btn sm" disabled={cliLoading} onClick={loadCli}>
            <Icon name="retry" className="sm" />
            {t("cliImport.scan")}
          </button>
        </div>
        <div className="fgroup">
          {cliErr && <div className="frow"><span className="warn" role="alert">{cliErr}</span></div>}
          {cliSessions.length === 0 && !cliLoading && (
            <div className="frow"><span className="fdesc">{t("cliImport.empty")}</span></div>
          )}
          {cliSessions.map((entry) => {
            const s = entry.session;
            if (!s) return null;
            const imported = s.importedSessionId !== "";
            return (
              <div key={`${entry.machineId}:${s.agent}:${s.sessionId}`} className="frow">
                <div className="ft">
                  <div className="fn">
                    {codingAgentTitle(s.agent)} · {s.title || s.sessionId.slice(0, 12)}
                  </div>
                  <div className="fdesc mono">
                    {entry.machineName || entry.machineId} · {s.cwd} · {t("cliImport.turns", { count: s.turnCount })}
                  </div>
                </div>
                {imported ? (
                  <button type="button" className="btn sm" onClick={() => window.aide?.showInMain({ session: s.importedSessionId })}>
                    {t("cliImport.openImported")}
                  </button>
                ) : (
                  <button type="button" className="btn sm primary" disabled={importingId === s.sessionId} onClick={() => void importCli(entry)}>
                    {importingId === s.sessionId ? t("cliImport.importing") : t("cliImport.importBtn")}
                  </button>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </>
  );
}
