import { useMemo, useRef, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { AgentStatus } from "@aide/proto/machine";
import type { Session, SessionEvent } from "@aide/proto/session";
import { formatContextWindow } from "@aide/core";
import { computeTelemetry, formatCompactTokens, formatTokPerSec, type StreamRateState } from "../composerTelemetry";
import { Icon } from "../icons";

export function ComposerTelemetry({
  agent,
  modelId,
  session,
  events,
  draft = "",
}: {
  agent?: AgentStatus;
  modelId?: string;
  session?: Session;
  events?: readonly SessionEvent[];
  draft?: string;
}) {
  const { t } = useTranslation("common");
  const streamRef = useRef<StreamRateState>({ turnSeq: 0n, startMs: 0, baseChars: 0, lastChars: 0, lastRate: 0 });

  const snap = useMemo(
    () =>
      computeTelemetry({
        agent,
        modelId,
        session,
        events,
        draft,
        streamState: streamRef.current,
        windowLabel: (k) =>
          k === "five_hour"
            ? "5h"
            : k === "seven_day"
              ? t("composer.telemetry.week")
              : k === "window_1440m"
                ? t("composer.telemetry.day")
                : k.replace("seven_day_", "7d "),
      }),
    [agent, modelId, session, events, draft, t],
  );

  const hasContext = snap.contextUsed > 0 || snap.contextMax > 0;
  const rateStr = formatTokPerSec(snap.tokPerSec);
  const hasRate = rateStr !== "";
  const hasQuotas = snap.quotas.length > 0;

  if (!hasContext && !hasRate && !hasQuotas) return null;

  const r = 4.5;
  const c = 2 * Math.PI * r;
  // No arc without both readings: how full the context is is then unknown.
  const ringRatio = snap.contextRatio;
  const ringTone = snap.contextRatio >= 0.9 ? "bad" : snap.contextRatio >= 0.75 ? "warn" : "ok";
  const contextText =
    snap.contextUsed > 0 && snap.contextMax > 0
      ? `${formatCompactTokens(snap.contextUsed)} / ${formatContextWindow(snap.contextMax)}`
      : snap.contextUsed > 0
        ? `${formatCompactTokens(snap.contextUsed)} tok`
        : `${t("composer.telemetry.context")} ${formatContextWindow(snap.contextMax)}`;
  const contextTip =
    snap.contextUsed > 0 && snap.contextMax > 0
      ? t("composer.telemetry.contextTip", {
          used: snap.contextUsed.toLocaleString(),
          max: snap.contextMax.toLocaleString(),
          pct: Math.round(snap.contextRatio * 100),
        })
      : snap.contextUsed > 0
        ? t("composer.telemetry.tokensTip", { used: snap.contextUsed.toLocaleString() })
        : t("composer.telemetry.contextWindowTip", { max: snap.contextMax.toLocaleString() });

  const items: { key: string; node: ReactNode }[] = [];

  if (hasContext) {
    items.push({
      key: "ctx",
      node: (
        <span className={`ctel-item ctel-ctx tone-${ringTone}`} title={contextTip}>
          <svg className="ctel-ring" viewBox="0 0 12 12" aria-hidden="true">
            <circle className="trk" cx="6" cy="6" r={r} />
            {ringRatio > 0 && (
              <circle
                className="arc"
                cx="6"
                cy="6"
                r={r}
                strokeDasharray={c}
                strokeDashoffset={c * (1 - ringRatio)}
              />
            )}
          </svg>
          <span>{contextText}</span>
        </span>
      ),
    });
  }

  if (hasRate) {
    items.push({
      key: "rate",
      node: (
        <span className="ctel-item ctel-rate" title={t("composer.telemetry.rateTip")}>
          <Icon name="pulse" className="sm ctel-ic" />
          <span>{rateStr} tok/s</span>
        </span>
      ),
    });
  }

  for (const q of snap.quotas) {
    const tip = t("composer.telemetry.quotaTip", {
      name: q.prefix || "Quota",
      used: q.usedPct,
      rem: q.remainingPct,
    });
    items.push({
      key: q.key,
      node: (
        <span className={`ctel-item ctel-quota tone-${q.tone}`} title={tip}>
          <span className="ctel-bar" aria-hidden="true">
            <i style={{ width: `${q.remainingPct}%` }} />
          </span>
          <span>
            {q.prefix ? `${q.prefix} ` : ""}
            {t("composer.telemetry.rem", { pct: q.remainingPct })}
          </span>
        </span>
      ),
    });
  }

  return (
    <div className="ctel" aria-label={t("composer.telemetry.label")}>
      {items.map((entry, i) => (
        <span key={entry.key} className="ctel-slot">
          {i > 0 && <span className="ctel-sep" aria-hidden="true" />}
          {entry.node}
        </span>
      ))}
    </div>
  );
}
