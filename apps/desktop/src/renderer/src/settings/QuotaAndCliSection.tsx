import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { agoText, codingAgentTitle, dateOf, durationText } from "@aide/core";
import type { CLISessionEntry } from "@aide/proto/local";
import type { AccountSwitchRecord, QuotaRecoveryPolicy } from "@aide/proto/machine";
import { local } from "../api";
import { Icon } from "../icons";
import { errorText, useNow, useStore } from "../store";
import { SRow, Switch } from "./common";

/**
 * Quota exhaustion recovery policy + account switch audit log (#265) and
 * Terminal CLI session discovery & import (#266) inside General settings.
 */
export function QuotaAndCliSection() {
  const { t } = useTranslation("settings");
  const st = useStore();
  const now = useNow(30_000);
  const onlineMachines = useMemo(
    () => st.machines.filter((m) => m.online || m.local),
    [st.machines],
  );
  const [machineId, setMachineId] = useState(() => onlineMachines.find((m) => m.local)?.machineId ?? onlineMachines[0]?.machineId ?? "");
  useEffect(() => {
    if (!machineId && onlineMachines[0]) setMachineId(onlineMachines[0].machineId);
  }, [machineId, onlineMachines]);

  const machine = st.machines.find((m) => m.machineId === machineId);
  const agents = useMemo(
    () => (machine?.status?.agents ?? []).filter((a) => a.available),
    [machine],
  );
  const [agent, setAgent] = useState("");
  useEffect(() => {
    if (!agent || !agents.some((a) => a.name === agent)) {
      setAgent(agents[0]?.name ?? "claude");
    }
  }, [agent, agents]);

  const currentAgentStatus = agents.find((a) => a.name === agent);
  const windows = currentAgentStatus?.usage?.windows ?? [];

  const [policy, setPolicy] = useState<QuotaRecoveryPolicy | null>(null);
  const [fallbackInput, setFallbackInput] = useState("");
  const [riskAck, setRiskAck] = useState(false);
  const [switchLogs, setSwitchLogs] = useState<AccountSwitchRecord[]>([]);
  const [quotaErr, setQuotaErr] = useState("");
  const [savingPolicy, setSavingPolicy] = useState(false);

  const loadQuota = useCallback(() => {
    if (!machineId || !agent) return;
    setQuotaErr("");
    Promise.all([
      local.getQuotaRecoveryPolicy({ machineId, agent }),
      local.listAccountSwitchLog({ machineId, agent, limit: 20 }),
    ]).then(
      ([polRes, logRes]) => {
        const p = polRes.policies.find((x) => x.agent === agent) ?? polRes.policies[0] ?? null;
        setPolicy(p);
        setFallbackInput((p?.fallbackAgents ?? []).join(", "));
        setRiskAck(Boolean(p?.autoSwitchRiskAcknowledged));
        setSwitchLogs(logRes.records);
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
    if (!machineId || !agent || savingPolicy) return;
    setSavingPolicy(true);
    setQuotaErr("");
    try {
      const next = {
        agent,
        autoResumeOnReset: patch.autoResumeOnReset ?? policy?.autoResumeOnReset ?? false,
        autoHandoffFallback: patch.autoHandoffFallback ?? policy?.autoHandoffFallback ?? false,
        fallbackAgents: patch.fallbackAgents ?? fallbackInput.split(",").map((s) => s.trim()).filter(Boolean),
        autoSwitchAccount: patch.autoSwitchAccount ?? policy?.autoSwitchAccount ?? false,
        autoSwitchRiskAcknowledged: patch.autoSwitchRiskAcknowledged ?? riskAck,
      };
      const res = await local.setQuotaRecoveryPolicy({ machineId, policy: next });
      if (res.policy) {
        setPolicy(res.policy);
        setFallbackInput(res.policy.fallbackAgents.join(", "));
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
      st.show(errorText(e));
    } finally {
      setImportingId("");
    }
  };

  const autoSwitchOn = Boolean(policy?.autoSwitchAccount);

  return (
    <>
      <div>
        <div className="fhead">
          {t("quota.title")}
          <span className={`quota-switch-pill ${autoSwitchOn ? "on" : "off"}`}>
            {autoSwitchOn ? t("quota.switchStatusOn") : t("quota.switchStatusOff")}
          </span>
        </div>
        <div className="fgroup">
          <SRow title={t("quota.machine")} desc={t("quota.machineDesc")}>
            <select className="field" value={machineId} onChange={(e) => setMachineId(e.target.value)}>
              {onlineMachines.map((m) => (
                <option key={m.machineId} value={m.machineId}>{m.machineName}</option>
              ))}
            </select>
          </SRow>
          <SRow title={t("quota.agent")}>
            <select className="field" value={agent} onChange={(e) => setAgent(e.target.value)}>
              {agents.length === 0 && <option value="claude">Claude Code</option>}
              {agents.map((a) => (
                <option key={a.name} value={a.name}>{codingAgentTitle(a.name)}</option>
              ))}
            </select>
          </SRow>
          {windows.length > 0 && (
            <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}>
              <div className="fn">{t("quota.burnRate")}</div>
              {windows.map((w) => {
                const etaDate = dateOf(w.estimatedExhaustionAt);
                const resetDate = dateOf(w.resetsAt);
                return (
                  <div key={w.key} className="fdesc" style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                    <span>{w.label || w.key}: <b>{Math.round(w.utilization)}%</b></span>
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
              disabled={savingPolicy}
              set={(on) => void savePolicy({ autoResumeOnReset: on })}
            />
          </SRow>
          <SRow title={t("quota.fallback")} desc={t("quota.fallbackDesc")}>
            <Switch
              label={t("quota.fallback")}
              on={Boolean(policy?.autoHandoffFallback)}
              disabled={savingPolicy}
              set={(on) => void savePolicy({ autoHandoffFallback: on })}
            />
          </SRow>
          <div className="frow">
            <div className="ft">
              <div className="fn">{t("quota.fallbackOrder")}</div>
              <div className="fdesc">{t("quota.fallbackOrderDesc")}</div>
            </div>
            <div style={{ display: "flex", gap: 6 }}>
              <input
                className="field mono"
                style={{ width: 180 }}
                value={fallbackInput}
                onChange={(e) => setFallbackInput(e.target.value)}
                placeholder="codex, opencode"
              />
              <button type="button" className="btn sm" disabled={savingPolicy} onClick={() => void savePolicy({})}>
                {t("quota.save")}
              </button>
            </div>
          </div>
          <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
              <div className="ft">
                <div className="fn">{t("quota.autoSwitch")}</div>
                <div className="fdesc" style={{ color: "var(--warn, #b45309)" }}>{t("quota.autoSwitchRisk")}</div>
              </div>
              <Switch
                label={t("quota.autoSwitch")}
                on={autoSwitchOn}
                disabled={savingPolicy || (!autoSwitchOn && !riskAck)}
                set={(on) => void savePolicy({ autoSwitchAccount: on, autoSwitchRiskAcknowledged: on ? true : riskAck })}
              />
            </div>
            <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12 }}>
              <input
                type="checkbox"
                checked={riskAck}
                onChange={(e) => {
                  const nextAck = e.target.checked;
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
                  <span>
                    {codingAgentTitle(rec.agent)}: {rec.fromAccount || "default"} → {rec.toAccount || "next"} ({rec.ok ? "OK" : rec.error})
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
