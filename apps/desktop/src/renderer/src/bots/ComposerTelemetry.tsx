import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { AgentStatus } from "@aide/proto/machine";
import { SessionStatus, type Session, type SessionCacheStatus, type SessionEvent } from "@aide/proto/session";
import { codingAgentTitle, formatContextWindow, isActive } from "@aide/core";
import { local } from "../api";
import { computeTelemetry, formatCompactTokens, formatCountdown, formatTokPerSec, formatUsageClock, type StreamRateState } from "../composerTelemetry";
import { Icon } from "../icons";
import { cacheUnavailable, dropCause } from "../plainWords";
import { errorText, useNow, useStore } from "../store";

export function ComposerTelemetry({
  machineId,
  agent,
  modelId,
  session,
  events,
  draft = "",
}: {
  machineId?: string;
  agent?: AgentStatus;
  modelId?: string;
  session?: Session;
  events?: readonly SessionEvent[];
  draft?: string;
}) {
  const { t } = useTranslation("common");
  const st = useStore();
  const streamRef = useRef<StreamRateState>({ turnSeq: 0n, startMs: 0, baseChars: 0, lastChars: 0, lastRate: 0 });
  const [refreshPhase, setRefreshPhase] = useState<"idle" | "refreshing" | "updated" | "failed">("idle");
  const [refreshErr, setRefreshErr] = useState("");
  const clearTimer = useRef<ReturnType<typeof setTimeout>>(undefined);

  useEffect(() => () => clearTimeout(clearTimer.current), []);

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

  const u = agent?.usage;
  const updatedHM = formatUsageClock(u?.fetchedAt);
  const usageFailed = Boolean(
    refreshPhase === "failed" ||
      u?.stale ||
      u?.unavailable === "failed" ||
      (u && u.windows.length === 0 && u.unavailable !== "" && u.unavailable !== "signed_out"),
  );
  const failReason = (refreshErr || u?.detail || u?.unavailable || "").trim();
  const hasQuotaSlot =
    snap.quotas.length > 0 ||
    updatedHM !== "" ||
    usageFailed ||
    refreshPhase === "refreshing" ||
    refreshPhase === "updated";
  const canRefreshQuota = Boolean(machineId && agent?.name);

  const onRefreshQuota = async () => {
    if (!machineId || !agent?.name || refreshPhase === "refreshing") return;
    clearTimeout(clearTimer.current);
    setRefreshPhase("refreshing");
    setRefreshErr("");
    try {
      await local.checkAgents({ machineId, onPurpose: true, agent: agent.name });
      await st.refresh();
      setRefreshPhase("updated");
      clearTimer.current = setTimeout(() => setRefreshPhase("idle"), 2200);
    } catch (e) {
      setRefreshErr(errorText(e));
      setRefreshPhase("failed");
    }
  };

  const hasContext = snap.contextUsed > 0 || snap.contextMax > 0;
  const rateStr = formatTokPerSec(snap.tokPerSec);
  const hasRate = rateStr !== "";
  const hasCache = Boolean(session?.cacheStatus);

  if (!hasContext && !hasRate && !hasQuotaSlot && !hasCache) return null;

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

  if (hasCache && session?.cacheStatus) {
    items.push({
      key: "cache",
      node: <CacheStatusSlot s={session} cs={session.cacheStatus} />,
    });
  }

  if (hasQuotaSlot) {
    const quotaTipParts = snap.quotas.map((q) =>
      t("composer.telemetry.quotaTip", {
        name: q.prefix || "Quota",
        used: q.usedPct,
        rem: q.remainingPct,
      }),
    );
    if (updatedHM) quotaTipParts.push(t("composer.telemetry.updatedAt", { time: updatedHM }));
    if (usageFailed && failReason) quotaTipParts.push(t("composer.telemetry.refreshFailedReason", { reason: failReason }));
    if (canRefreshQuota && agent) quotaTipParts.push(t("composer.telemetry.refreshTip", { agent: codingAgentTitle(agent.name) }));

    const quotaInner = (
      <>
        {snap.quotas.map((q, qi) => (
          <span key={q.key} className={`ctel-item ctel-quota tone-${q.tone}`}>
            {qi > 0 && <span className="ctel-subsep" aria-hidden="true">·</span>}
            <span className="ctel-bar" aria-hidden="true">
              <i style={{ width: `${q.remainingPct}%` }} />
            </span>
            <span>
              {q.prefix ? `${q.prefix} ` : ""}
              {t("composer.telemetry.rem", { pct: q.remainingPct })}
            </span>
          </span>
        ))}
        {updatedHM && <span className="ctel-updated">{t("composer.telemetry.updatedAt", { time: updatedHM })}</span>}
        {refreshPhase === "refreshing" ? (
          <span className="ctel-status">{t("composer.telemetry.refreshing")}</span>
        ) : refreshPhase === "updated" && !usageFailed ? (
          <span className="ctel-status ok">{t("composer.telemetry.refreshed")}</span>
        ) : usageFailed ? (
          <span className="ctel-status warn" data-testid="quota-refresh-failed">
            {failReason ? t("composer.telemetry.refreshFailedReason", { reason: compactReason(failReason) }) : t("composer.telemetry.refreshFailed")}
          </span>
        ) : null}
      </>
    );

    items.push({
      key: "quota",
      node: canRefreshQuota ? (
        <button
          type="button"
          className="ctel-quota-btn"
          data-testid="quota-refresh-btn"
          disabled={refreshPhase === "refreshing"}
          title={quotaTipParts.join("\n")}
          onClick={() => void onRefreshQuota()}
        >
          {quotaInner}
        </button>
      ) : (
        <span className="ctel-quota-group" title={quotaTipParts.join("\n")}>
          {quotaInner}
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

function compactReason(s: string): string {
  const oneLine = s.replace(/\s+/g, " ").trim();
  return oneLine.length > 48 ? `${oneLine.slice(0, 47)}…` : oneLine;
}

export function CacheStatusSlot({ s, cs }: { s: Session; cs: SessionCacheStatus }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [warming, setWarming] = useState(false);
  const expiresMs = cs.expiresAt && cs.expiresAt.seconds > 0n ? Number(cs.expiresAt.seconds) * 1000 : 0;
  const activeCountdown = expiresMs > 0 && (cs.warmth === "hot" || cs.warmth === "warm");

  const warmOnce = async () => {
    if (warming) return;
    setWarming(true);
    try {
      await st.run(() => local.warmSessionCache({ sessionId: s.sessionId }), t("composer.telemetry.warmed"));
    } finally {
      setWarming(false);
    }
  };

  const toggleAuto = () => {
    const next = !cs.autoWarmup;
    void st.run(
      () => local.setSessionAutoWarmup({ sessionId: s.sessionId, autoWarmup: next }),
      t(next ? "composer.telemetry.autoWarmOn" : "composer.telemetry.autoWarmOff"),
    );
  };

  const canAct = s.status !== SessionStatus.ARCHIVED && !isActive(s) && cs.warmth !== "under_threshold" && cs.unavailableReason === "";

  return (
    <span className="ctel-cache" data-testid="cache-telemetry">
      {activeCountdown ? <LiveCacheLabel expiresMs={expiresMs} /> : <StaticCacheLabel cs={cs} />}
      {cs.lastDropCause !== "" && (
        <span
          className="ctel-pill warn"
          title={t("composer.telemetry.cacheDropTip", {
            // 原因说成话，不露代码（工单 #291 #65）
            cause: t(`composer.telemetry.dropCause.${dropCause(cs.lastDropCause)}`),
            tokens: Number(cs.lastDropWastedTokens).toLocaleString(),
          })}
        >
          {t("composer.telemetry.cacheDrop", { cause: t(`composer.telemetry.dropCause.${dropCause(cs.lastDropCause)}`) })}
        </span>
      )}
      {s.status !== SessionStatus.ARCHIVED && cs.unavailableReason === "" && (
        <>
          <button
            type="button"
            className="ctel-act"
            data-testid="cache-warm-once"
            disabled={!canAct || warming}
            onClick={() => void warmOnce()}
          >
            {warming ? t("composer.telemetry.warming") : t("composer.telemetry.warmOnce")}
          </button>
          <button
            type="button"
            className={`ctel-act ${cs.autoWarmup ? "on" : ""}`}
            data-testid="cache-auto-warm"
            aria-pressed={cs.autoWarmup}
            onClick={toggleAuto}
          >
            {t("composer.telemetry.autoWarm")}
          </button>
        </>
      )}
    </span>
  );
}

function LiveCacheLabel({ expiresMs }: { expiresMs: number }) {
  const { t } = useTranslation("common");
  const now = useNow(1000);
  const remSec = Math.max(0, Math.floor((expiresMs - now.getTime()) / 1000));
  if (remSec <= 0) {
    return <span className="ctel-cache-lbl cold">{t("composer.telemetry.cacheCold")}</span>;
  }
  return (
    <span className={`ctel-cache-lbl ${remSec <= 60 ? "warn" : "hot"}`}>
      {t("composer.telemetry.cacheHot", { countdown: formatCountdown(remSec) })}
    </span>
  );
}

function StaticCacheLabel({ cs }: { cs: SessionCacheStatus }) {
  const { t } = useTranslation("common");
  if (cs.unavailableReason !== "") {
    // 机器给的是英文原因：认得的说成话，不认得的一句「读不到」（工单 #291 #65）
    const why = cacheUnavailable(cs.unavailableReason);
    if (why === "notYet") {
      return <span className="ctel-cache-lbl muted">{t("composer.telemetry.cacheUnknown")}</span>;
    }
    return (
      <span className="ctel-cache-lbl muted">
        {t("composer.telemetry.cacheUnavailable", { reason: t(`composer.telemetry.cacheWhy.${why}`) })}
      </span>
    );
  }
  if (cs.warmth === "under_threshold") {
    return <span className="ctel-cache-lbl muted">{t("composer.telemetry.cacheUnder")}</span>;
  }
  if (cs.warmth === "hot" || cs.warmth === "warm") {
    return <span className="ctel-cache-lbl hot">{t("composer.telemetry.cacheWarm")}</span>;
  }
  if (cs.warmth === "cold") {
    return <span className="ctel-cache-lbl cold">{t("composer.telemetry.cacheCold")}</span>;
  }
  return <span className="ctel-cache-lbl muted">{t("composer.telemetry.cacheUnknown")}</span>;
}
