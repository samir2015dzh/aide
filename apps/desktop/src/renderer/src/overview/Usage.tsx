import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { QueryWorkResponse } from "@aide/proto/local";
import {
  agoText, codingAgentShort, codingAgentTitle, dateOf, dayKey, language, silentBurnsOf, tokensText, usageGroups, usageParts, usageRequest, usageYear,
  type UsageCell, type UsageGroup, type UsagePart,
} from "@aide/core";
import { AgentLogo } from "@aide/ui";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { machineLabel } from "../health";
import { Icon } from "../icons";
import { Segmented } from "../Picker";
import { useStore } from "../store";
import { useBurns } from "./burns";

/** A day as the overview's header and the usage tip show it: "Mon, Sep 29". */
export function dayText(d: Date): string {
  const date = new Intl.DateTimeFormat(language(), { month: "short", day: "numeric" }).format(d);
  const weekday = new Intl.DateTimeFormat(language(), { weekday: "short" }).format(d);
  return i18n.t("overview:day", { date, weekday });
}

/**
 * The usage as read: res null until the first answer; failed when it could not be read and nothing was before (a later
 * failure keeps the last answer), with retry (工单 #291 #18: never shown as 0 while reading or after failing).
 */
export type UsageRead = { res: QueryWorkResponse | null; failed: boolean; retry: () => void };

/** A year of work by day and agent (QueryWork, answered from what aided holds), asked again when its counts move. */
export function useUsage(now: Date): UsageRead {
  const st = useStore();
  const [res, setRes] = useState<QueryWorkResponse | null>(null);
  const [failed, setFailed] = useState(false);
  const [again, setAgain] = useState(0);
  const today = dayKey(now);
  useEffect(() => {
    let stop = false;
    setFailed(false);
    local
      .queryWork(usageRequest(now))
      .then((r) => !stop && setRes(r))
      .catch(() => !stop && setFailed(true)); // the last answer, if any, kept as it was
    return () => {
      stop = true;
    };
    // Asked again each day, and as the counts move.
  }, [today, st.workVersion, again]);
  return useMemo(() => ({ res, failed, retry: () => setAgain((n) => n + 1) }), [res, failed]);
}

/**
 * The year's days, a cell each (about 371): drawn again only when the days or what they say change, not with the
 * store or the clock (工单 #291 #32).
 */
const HeatCells = memo(function HeatCells({ cells, today, label, hover, leave }: {
  cells: (UsageCell | null)[];
  today: number;
  label: string;
  hover: (c: UsageCell, el: HTMLElement) => void;
  leave: () => void;
}) {
  return (
    <div className="u-cells" role="img" aria-label={label} onMouseLeave={leave}>
      {cells.map((c, i) =>
        c ? (
          <div key={i} className={`l${c.level} ${i === today ? "today" : ""}`} onMouseEnter={(e) => hover(c, e.currentTarget)} />
        ) : (
          <div key={i} className="none" />
        ),
      )}
    </div>
  );
});

/** How the year's tokens were last split (工单 #142): kept while the app runs, as the overview comes and goes; by agent to start with, as upstream's. */
let lastGroup: UsageGroup = usageGroups[0];

/** "Usage": a year of tokens by day, as GitHub's contributions, and the year's tokens by coding agent or by machine. */
export const Usage = memo(function Usage({ now, res: read }: { now: Date; res: UsageRead }) {
  const { t } = useTranslation("overview");
  const { res, failed, retry } = read;
  // Not read yet (or not readable): its numbers are a dash, never 0 (工单 #291 #18).
  const num = (text: string) => (res ? text : "—");
  // Its days change with the day, not with each tick of the clock (工单 #291 #32).
  const today = dayKey(now);
  const y = useMemo(() => usageYear(res, now), [res, today]); // eslint-disable-line react-hooks/exhaustive-deps
  // The same answer split one way or the other: the parts add up to the year's total and a day's to the day's.
  const [group, setGroup] = useState<UsageGroup>(lastGroup);
  const parts = useMemo(() => usageParts(res, now, group), [res, today, group]); // eslint-disable-line react-hooks/exhaustive-deps
  const card = useRef<HTMLDivElement>(null);
  const tipRef = useRef<HTMLDivElement>(null);
  const [tip, setTip] = useState<{ c: UsageCell; rawX: number; x: number; y: number } | null>(null);
  // The same from render to render, so the heat map's cells are not drawn again (HeatCells).
  const hover = useCallback((c: UsageCell, el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    const b = card.current?.getBoundingClientRect();
    if (!b) return;
    const rawX = r.left - b.left + r.width / 2;
    setTip({ c, rawX, x: Math.min(Math.max(rawX, 70), Math.max(70, b.width - 70)), y: r.top - b.top });
  }, []);
  const leave = useCallback(() => setTip(null), []);
  useLayoutEffect(() => {
    if (!tip || !tipRef.current || !card.current) return;
    const half = tipRef.current.offsetWidth / 2 + 10;
    const w = card.current.clientWidth;
    const clamped = Math.min(Math.max(tip.rawX, half), Math.max(half, w - half));
    if (Math.abs(clamped - tip.x) > 0.5) setTip((prev) => (prev ? { ...prev, x: clamped } : null));
  }, [tip]);
  const month = new Intl.DateTimeFormat(language(), { month: "short" });
  // A weekday's initial, 0 for Sunday (4 January 2026 was one).
  const weekday = (day: number) => new Intl.DateTimeFormat(language(), { weekday: "narrow" }).format(new Date(2026, 0, 4 + day));
  let lastMonth = -1;
  const months = Array.from({ length: y.weeks }, (_, w) => {
    const c = y.cells[w * 7];
    const m = c ? c.date.getMonth() : lastMonth;
    const label = c && m !== lastMonth ? month.format(c.date) : "";
    lastMonth = m;
    return label;
  });
  // Machines counted only up to their last sync, or still taking their history.
  const st = useStore();
  const { rows: burns, stop: stopBurn } = useBurns(now);
  const name = (id: string) => st.machines.find((m) => m.machineId === id)?.machineName ?? id;
  // A part by its name, never its id (工单 #139): this Mac as the text names it elsewhere, a machine since removed says so.
  const machineOf = (id: string) => st.machines.find((m) => m.machineId === id);
  const partName = (p: UsagePart) =>
    p.other ? t("usage.other") : group === "agent" ? codingAgentShort(p.id) : machineOf(p.id) ? machineLabel(machineOf(p.id)!) : t("usage.goneMachine");
  const partIcon = (p: UsagePart) => (p.other ? <i className="u-dot" /> : group === "agent" ? <AgentLogo agent={p.id} size={14} /> : <Icon name="laptop" className="sm" />);
  const syncing = (res?.sources ?? []).filter((s) => s.syncing).map((s) => name(s.machineId));
  const behind = (res?.sources ?? []).filter((s) => !s.live && !s.syncing && s.syncedAt);
  const oldest = behind.length ? new Date(Math.min(...behind.map((s) => Number(s.syncedAt!.seconds) * 1000))) : null;
  const todayCell = y.cells.findLastIndex((c) => c !== null);
  return (
    <section aria-label={t("usage.title")}>
      <div className="sec-h">{t("usage.title")}</div>
      <div className="card usage" ref={card}>
        {burns.length > 0 && (
          <div className="u-burns" data-testid="usage-silent-burns">
            {burns.map((row) => {
              const { key, alert, text } = row;
              const title = alert.title || st.sessions.find((s) => s.sessionId === alert.sessionId)?.title || alert.sessionId.slice(0, 8);
              const agent = codingAgentTitle(alert.agent || "antigravity");
              return (
                <div key={key} className={`ov-warn u-burn-row ${row.state === "stopped" ? "stopped" : ""}`}>
                  <Icon name={row.state === "stopped" ? "check" : "warn"} className="sm" />
                  <div className="u-burn-t">
                    <b>{t(alert.kind === "safety_monitor" ? "silentBurn.safetyTitle" : "silentBurn.title", { title })}</b>
                    {row.state === "stopped" ? (
                      <span role="status">{row.note}</span>
                    ) : (
                      <>
                        <span>{`${agent} · ${text.what}`}</span>
                        <span>{text.evidence}</span>
                        {(text.turnUse || text.process) && <span className="u-burn-turns">{[text.turnUse, text.process].filter(Boolean).join(" · ")}</span>}
                      </>
                    )}
                  </div>
                  {alert.sessionId !== "" && row.state !== "stopped" && (
                    <button type="button" className="btn sm primary" disabled={row.state === "stopping"} onClick={() => stopBurn(row)}>
                      <Icon name="stop" className="sm" />
                      {row.state === "stopping" ? i18n.t("common:tasks.stopping") : t("silentBurn.stopNow")}
                    </button>
                  )}
                  {alert.sessionId !== "" && (
                    <button type="button" className="btn sm" onClick={() => st.select(alert.sessionId)}>
                      {t("attention.open")}
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        )}
        <div className="u-top">
          <div className="u-big">
            <small>{t("usage.year")}</small>
            <b>{num(tokensText(y.total))}</b>
          </div>
          {res && y.delta !== null && <span className="u-delta">{y.delta >= 0 ? "↑" : "↓"} {Math.abs(y.delta)}%<span>{t("usage.last30")}</span></span>}
          <div className="u-kpis">
            <div className="u-kpi"><small>{t("usage.today")}</small><b>{num(tokensText(y.today))}</b></div>
            <div className="u-kpi"><small>{t("usage.activeDays")}</small><b>{num(t("usage.days", { count: y.active }))}</b></div>
            <div className="u-kpi"><small>{t("usage.streak")}</small><b>{num(t("usage.days", { count: y.streak }))}</b></div>
          </div>
        </div>
        <div className="u-heat">
          <div className="u-in" style={{ "--weeks": y.weeks } as React.CSSProperties}>
            <div className="u-months" aria-hidden="true">
              {months.map((m, i) => <span key={i}>{m}</span>)}
            </div>
            <div className="u-wd" aria-hidden="true">
              <span /><span>{weekday(1)}</span><span /><span>{weekday(3)}</span><span /><span>{weekday(5)}</span><span />
            </div>
            <HeatCells
              cells={y.cells}
              today={todayCell}
              label={res ? t("usage.cells", { tokens: tokensText(y.total), active: y.active }) : failed ? t("usage.failed") : t("usage.loading")}
              hover={hover}
              leave={leave}
            />
          </div>
        </div>
        <div className="u-foot">
          {y.total > 0 ? (
            <div className="u-mix">
              {/* What the year's tokens are split by (工单 #142): its two ways shown at once, not a filter. */}
              <Segmented
                label={t("usage.group")}
                value={group}
                onChange={(g) => setGroup((lastGroup = g))}
                options={usageGroups.map((g) => ({ value: g, label: t(g === "agent" ? "usage.byAgent" : "usage.byMachine"), title: g === "machine" ? t("usage.byMachineHint") : undefined }))}
              />
              {parts.map((p) => (
                <span key={`${p.other}:${p.id}`} className="u-part">
                  {partIcon(p)}
                  {partName(p)}
                  <b>{tokensText(p.tokens)}</b>
                  <small>{Math.round(p.share * 100)}%</small>
                </span>
              ))}
            </div>
          ) : (
            <span className="u-empty" role={failed && !res ? "alert" : undefined}>
              {res ? (
                t("usage.empty")
              ) : failed ? (
                <>
                  {t("usage.failed")}{" "}
                  <button type="button" className="link sm" onClick={retry}>
                    {t("usage.retry")}
                  </button>
                </>
              ) : (
                t("usage.loading")
              )}
            </span>
          )}
          <div className="u-scale" aria-hidden="true">{t("usage.less")}{[0, 1, 2, 3, 4].map((l) => <div key={l} className={`l${l}`} />)}{t("usage.more")}</div>
        </div>
        {/* Where the numbers come from, under the legend in small print, not in its row (工单 #140 P21). */}
        {syncing.length > 0 ? (
          <p className="u-source">{t("usage.syncing", { machines: syncing.join(t("listSeparator")) })}</p>
        ) : (
          oldest && <p className="u-source">{t("usage.behind", { machines: behind.map((s) => name(s.machineId)).join(t("listSeparator")), time: new Intl.DateTimeFormat(language(), { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" }).format(oldest) })}</p>
        )}
        {tip && (
          <div className="u-tip" ref={tipRef} style={{ left: tip.x, top: tip.y }}>
            <b>{tip.c.tokens ? `${tokensText(tip.c.tokens)} tokens` : t("usage.noUsage")}</b>
            {tip.c.sessions > 0 && t("usage.sessions", { count: tip.c.sessions })}
            <br />
            {dayText(tip.c.date)}
            {/* The day in the parts the footer names: they add up to the day's tokens. */}
            {tip.c.tokens > 0 && (
              <span className="u-parts">
                {parts.filter((p) => p.days.get(tip.c.key)).map((p) => (
                  <span key={`${p.other}:${p.id}`}>
                    <span>{partName(p)}</span>
                    <em>{tokensText(p.days.get(tip.c.key)!)}</em>
                  </span>
                ))}
              </span>
            )}
          </div>
        )}
      </div>
    </section>
  );
});
