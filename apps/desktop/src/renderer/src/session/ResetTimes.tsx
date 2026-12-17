import { useTranslation } from "react-i18next";
import { ResetSource, type Failure, type Session } from "@aide/proto/session";
import { autoResumeLine, codingAgentTitle, estimateHint, resetLine } from "@aide/core";
import { useNow, useStore } from "../store";

/**
 * Where a session's failure is told: when it can be tried again (its quota's reset, a rate limit's end), an estimate
 * set apart from an exact time, and whether the machine resumes it by itself after its quota resets, with the way to
 * the setting when that is off (工单 #293).
 */
export function ResetTimes({ s, failure }: { s: Session; failure: Failure | undefined }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const now = useNow(30_000);
  const line = resetLine(failure, now);
  const policy = st.machines.find((m) => m.machineId === s.machineId)?.status?.agents.find((a) => a.name === s.agent)?.quotaRecovery;
  const resume = autoResumeLine(s, policy ? policy.autoResumeOnReset : undefined, now);
  if (!line && !resume) return null;
  const hint = line?.estimate ? estimateHint(codingAgentTitle(s.agent)) : "";
  return (
    <div className="qf-times" data-testid="failure-times">
      {line && (
        <div className={line.estimate ? "qf-reset est" : "qf-reset"} data-testid="failure-reset" data-estimate={line.estimate ? "yes" : "no"} title={hint || undefined}>
          {line.text}
        </div>
      )}
      {hint && <div className="qf-hint">{hint}</div>}
      {resume && (
        <div className="qf-resume" data-testid="failure-resume">
          {resume.text}
          {!resume.scheduled && (
            <button type="button" className="link" data-testid="failure-resume-settings" onClick={() => window.aide?.openSettings(`general/quota/${s.machineId}/${s.agent}`)}>
              {t("chat.resumeSettings")}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/** When a turn waiting after a rate limit or a dropped connection retries by itself (工单 #293 #4), while it waits. */
export function RetryAt({ failure }: { failure: Failure | undefined }) {
  const now = useNow(30_000);
  const line = failure?.resetSource === ResetSource.RETRY ? resetLine(failure, now) : undefined;
  return line ? <span className="qf-retry" data-testid="failure-retry-at">{line.text}</span> : null;
}
