import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AutomationEntry, ListAutomationsResponse } from "@aide/proto/local";
import { agoText, dateOf } from "@aide/core";
import { codingAgentTitle } from "@aide/ui";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { machineTime, outcomeName, scheduleWords, zoneText } from "../automations";
import { Icon } from "../icons";
import { looksInternal } from "../errorWords";
import { errorText, useNow, useStore } from "../store";
import { Switch } from "./common";

/**
 * Automations (工单 #189, docs/automations.md): the owner's prompts that machines start as new sessions on a
 * schedule, over every machine that answers — each with where it works, its agent, its schedule in words on its
 * machine's own clock, whether it is on, its last run (its session one click away) and its next. Made and changed in
 * a sheet; a new one is off until turned on here; Run Once works either way.
 */
export function Automations() {
  const { t } = useTranslation("settings");
  const st = useStore();
  const now = useNow(30_000);
  const [res, setRes] = useState<ListAutomationsResponse>();
  const [error, setError] = useState("");
  const [runningId, setRunningId] = useState<string | null>(null);
  const load = useCallback(() => {
    local.listAutomations({}).then(
      (r) => (setRes(r), setError("")),
      (e) => setError(errorText(e)),
    );
  }, []);
  const up = !!st.status && !st.reconnecting;
  // Again when a sheet closes (one was made, changed or deleted), and now and then: runs come by themselves.
  useEffect(() => {
    if (up && !st.sheet) load();
  }, [load, up, st.sheet]);
  useEffect(() => {
    if (!up) return;
    const i = setInterval(load, 30_000);
    return () => clearInterval(i);
  }, [load, up]);

  const zones = res?.zones ?? [];
  const zoneOf = (machineId: string) => zones.find((z) => z.machineId === machineId);
  const when = (d: Date | undefined, machineId: string) => {
    if (!d) return "";
    return `${machineTime(d, i18n.language, zoneOf(machineId))} (${agoText(d, now)})`;
  };
  const save = (e: AutomationEntry, enabled: boolean) => {
    const a = e.automation!;
    st.run(() => local.saveAutomation({ machineId: e.machineId, automation: { ...a, enabled } }), t(enabled ? "automations.turnedOn" : "automations.turnedOff", { name: a.name })).then(load);
  };
  const runNow = (e: AutomationEntry) => {
    const a = e.automation!;
    const id = `${e.machineId}/${a.automationId}`;
    if (runningId === id) return;
    setRunningId(id);
    st.run(() => local.runAutomation({ machineId: e.machineId, automationId: a.automationId }), t("automations.ran", { name: a.name }))
      .then(load)
      .finally(() => setRunningId((cur) => (cur === id ? null : cur)));
  };
  const remove = (e: AutomationEntry) => {
    const a = e.automation!;
    st.set({
      sheet: {
        kind: "confirm",
        title: t("automations.deleteTitle", { name: a.name }),
        message: t("automations.deleteMessage"),
        button: t("automations.delete"),
        run: () => local.deleteAutomation({ machineId: e.machineId, automationId: a.automationId }),
        done: t("automations.deleted", { name: a.name }),
      },
    });
  };
  const open = (id: string) => window.aide?.showInMain({ session: id });

  return (
    <div className="form">
      {/* A read that failed after one that worked: above the list kept as it was (工单 #291 #18). */}
      {error && res && <p className="set-note warn">{error}</p>}
      <div className="ops-bar">
        <div className="fhead">{t("automations.head")}</div>
        <button type="button" className="btn sm" onClick={() => st.set({ sheet: { kind: "automation", zones } })}>
          <Icon name="plus" className="sm" />
          {t("automations.new")}
        </button>
      </div>
      {res && res.automations.length > 0 ? (
        <div className="fgroup" role="list" aria-label={t("automations.head")}>
          {res.automations.map((e) => {
            const a = e.automation!;
            const rowId = `${e.machineId}/${a.automationId}`;
            const run = a.lastRun;
            const outcome = outcomeName(run);
            const at = when(dateOf(run?.at), e.machineId);
            const last = outcome ? t(`automations.last.${outcome}`, { when: at, error: runError(run?.error ?? "") }) : t("automations.last.never");
            const session = outcome === "started" ? run!.sessionId : "";
            return (
              <div key={rowId} className="frow au-row" role="listitem" aria-label={a.name}>
                <div className="ft">
                  <div className="fn">{a.name}</div>
                  <div className="fdesc">
                    {[`${e.machineName || e.machineId}/${a.projectId}`, codingAgentTitle(a.agent), scheduleWords(t, a.schedule), zoneText(zoneOf(e.machineId)) ?? t("automations.zoneUnknown")].join(" · ")}
                  </div>
                  <div className={`fdesc au-last ${outcome === "failed" ? "warn" : ""}`}>
                    <span>{last}</span>
                    {run?.manual && <span> {t("automations.manual")}</span>}
                    {session && (
                      <button type="button" className="link" onClick={() => open(session)}>
                        {t("automations.openSession")}
                      </button>
                    )}
                    <span className="au-next">{a.enabled ? t("automations.next", { when: when(dateOf(a.nextRunAt), e.machineId) }) : t("automations.off")}</span>
                  </div>
                </div>
                <div className="au-acts">
                  <button type="button" className="btn sm" disabled={runningId === rowId} onClick={() => runNow(e)}>
                    <Icon name="play" className="sm" />
                    {t("automations.runNow")}
                  </button>
                  <button type="button" className="btn sm" onClick={() => st.set({ sheet: { kind: "automationRuns", entry: e, zones } })}>
                    {t("automations.runs")}
                  </button>
                  <button type="button" className="btn sm" onClick={() => st.set({ sheet: { kind: "automation", entry: e, zones } })}>
                    {t("automations.edit")}
                  </button>
                  <button type="button" className="btn sm" onClick={() => remove(e)}>
                    {t("automations.delete")}
                  </button>
                  <Switch on={a.enabled} label={t("automations.enabled", { name: a.name })} set={(on) => save(e, on)} />
                </div>
              </div>
            );
          })}
        </div>
      ) : (
        <div className="fgroup">
          {/* Reading, failed with a retry, or none: one at a time, never failed and still reading (工单 #291 #18). */}
          {res ? (
            <div className="frow muted">{t("automations.none")}</div>
          ) : error ? (
            <div className="frow" role="alert">
              <span className="warn">{t("load.failed", { why: error })}</span>
              <button type="button" className="btn sm" onClick={() => (setError(""), load())}>
                {t("load.retry")}
              </button>
            </div>
          ) : (
            <div className="frow muted">{t("automations.loading")}</div>
          )}
        </div>
      )}
      {res && res.unreachable.length > 0 && (
        <p className="set-note warn">{t("automations.unreachable", { machines: res.unreachable.map((u) => u.machineName || u.machineId).join(t("listSeparator")) })}</p>
      )}
      <p className="set-note">{t("automations.note")}</p>
    </div>
  );
}

/** Why a run did not start, as aided said it; its own internal text not (工单 #235): what it means, the rest in the log. */
function runError(e: string): string {
  return looksInternal(e) ? i18n.t("common:errorUnexpected") : e;
}
