import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AutomationEntry, AutomationZone } from "@aide/proto/local";
import type { AutomationRun } from "@aide/proto/machine";
import { dateOf } from "@aide/core";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { machineTime, runResult, runTone, zoneText } from "../automations";
import { errorText, useStore } from "../store";

/**
 * An automation's run history (工单 #275, docs/automations.md): each run, newest first, with when it was due, when
 * it started, how it went in a word and why, and its session, which opens from the row; a deleted session's row is
 * grey and says so. The machine keeps the last 90 days, at most 200 runs.
 */
export function AutomationRunsSheet({ entry, zones }: { entry: AutomationEntry; zones: AutomationZone[] }) {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const a = entry.automation!;
  const z = zones.find((x) => x.machineId === entry.machineId);
  const [runs, setRuns] = useState<AutomationRun[]>();
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    local.listAutomationRuns({ machineId: entry.machineId, automationId: a.automationId }).then(
      (r) => live && (setRuns(r.runs), setError("")),
      (e) => live && setError(errorText(e)),
    );
    return () => {
      live = false;
    };
  }, [entry.machineId, a.automationId]);
  const when = (d: Date | undefined) => (d ? machineTime(d, i18n.language, z) : "—");
  const open = (id: string) => {
    st.set({ sheet: null });
    window.aide?.showInMain({ session: id });
  };
  const machine = entry.machineName || entry.machineId;

  return (
    <>
      <h3 id="sheet-title">{t("automationRuns.title", { name: a.name })}</h3>
      <p className="sub">{t("automationRuns.sub", { machine, zone: zoneText(z) ?? t("automationRuns.zoneUnknown") })}</p>
      {error && <p className="set-note warn">{error}</p>}
      {runs && runs.length === 0 && <p className="sub">{t("automationRuns.none")}</p>}
      {!runs && !error && <p className="sub">{t("automationRuns.loading")}</p>}
      {runs && runs.length > 0 && (
        <div className="au-runs" role="table" aria-label={t("automationRuns.title", { name: a.name })}>
          <div className="au-run head" role="row">
            <span role="columnheader">{t("automationRuns.due")}</span>
            <span role="columnheader">{t("automationRuns.started")}</span>
            <span role="columnheader">{t("automationRuns.result")}</span>
            <span role="columnheader">{t("automationRuns.note")}</span>
            <span role="columnheader">{t("automationRuns.session")}</span>
          </div>
          {runs.map((r, i) => {
            const res = runResult(r);
            const started = r.outcome === 1 || r.outcome === 5;
            const ended = dateOf(r.endedAt);
            const notes = [
              r.outcome === 5 ? t("automationRuns.deferred") : "",
              res === "startFailed" || res === "skipped" ? r.error : "",
              res === "missed" ? t("automationRuns.missedWhy") : "",
              res === "failed" ? r.failureMessage || t("automationRuns.failedNoWhy") : "",
              res === "interrupted" ? t("automationRuns.interruptedWhy") : "",
              ended && (res === "succeeded" || res === "failed") ? t("automationRuns.ended", { when: when(ended) }) : "",
            ].filter((x) => x);
            return (
              <div key={i} className="au-run" role="row">
                <span role="cell">{r.manual ? t("automationRuns.manual") : when(dateOf(r.scheduledFor) ?? dateOf(r.at))}</span>
                <span role="cell" className={started || r.outcome === 2 ? "" : "dim"}>{started || r.outcome === 2 ? when(dateOf(r.at)) : "—"}</span>
                <span role="cell">
                  <span className={`au-badge ${runTone(res)}`}>
                    {res === "missed" && r.missedCount > 1 ? t("automationRuns.missedTimes", { n: r.missedCount }) : t(`automationRuns.results.${res}`)}
                  </span>
                </span>
                <span role="cell" className="au-note" title={notes.join(" · ")}>{notes.join(" · ")}</span>
                <span role="cell">
                  {!r.sessionId ? (
                    <span className="dim">—</span>
                  ) : r.sessionGone ? (
                    <span className="au-gone" title={t("automationRuns.gone")} aria-disabled="true">{t("automationRuns.gone")}</span>
                  ) : (
                    <button type="button" className="link" onClick={() => open(r.sessionId)}>
                      {t("automationRuns.open")}
                    </button>
                  )}
                </span>
              </div>
            );
          })}
        </div>
      )}
      <div className="sheet-foot">
        <button className="btn" onClick={() => st.set({ sheet: null })}>{t("close")}</button>
      </div>
    </>
  );
}
