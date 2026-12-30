import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  agoText,
  dateOf,
  durationText,
  failureHeadline,
  formatContextWindow,
  isInterruption,
  modelTitle,
  transcript,
  type Bot,
} from "@aide/core";
import type { AntigravitySearchHitEntry, AntigravitySessionEntry } from "@aide/proto/local";
import { EventView, type AntigravitySessionStats, type SessionEvent } from "@aide/proto/session";
import { instanceFrom, rcHome, rcLink, savedInstance, saveInstance } from "../agyRemote";
import { local } from "../api";
import { formatCompactTokens, formatTokPerSec } from "../composerTelemetry";
import { ToolRow } from "../dsh/ToolRow";
import { More, Unfold } from "../Fold";
import { Icon } from "../icons";
import { ContextStrip, ReadOnlyFoot, SessionHead } from "../SessionHead";
import { Segmented } from "../Picker";
import { AgentText, FailLine, TimeLine, UserBubble } from "../session/Chat";
import { ToBottomStick, useFollowEnd } from "../session/FollowEnd";
import { followRows } from "../session/followEndLogic";
import { ReadRows, turnShows } from "../session/ReadRows";
import { readRows, type ReadRow } from "../session/readOnlyRows";
import type { VirtualRows } from "../session/useVirtualRows";
import { errorText, useNow, useStore } from "../store";
import { withEarlier } from "../eventPages";
import { consumeSessionJump, setPendingSessionJump, subscribeSessionJump } from "./searchJump";

const pageSize = 200;

function baseName(p: string): string {
  const parts = p.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

/** An Antigravity conversation's line: model, messages, tools, errors, time, folder; or why it can't be read yet (#207). */
export function useAgyLine(): (e: AntigravitySessionEntry, withTime: boolean) => string {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  return (e, withTime) => {
    const s = e.session!;
    const at = dateOf(s.lastActivityAt);
    return [
      !s.source ? t("agy.unreadable") : t("agy.turns", { count: s.turns }),
      s.model ? modelTitle(s.model) : "",
      s.toolCalls > 0 ? t("agy.tools", { count: s.toolCalls }) : "",
      s.errorCount > 0 ? t("agy.errors", { count: s.errorCount }) : "",
      withTime && at ? agoText(at, now) : "",
      baseName(s.cwd),
    ]
      .filter(Boolean)
      .join(" · ");
  };
}

/** The dot of an Antigravity conversation (统一稿 B): ended, grey; one whose format can't be read, red. */
export const agyDot = (e: AntigravitySessionEntry) => (e.session!.source ? "ended" : "error");

/** What was said in one Antigravity archive conversation, including tool calls, errors, and detailed stats (#207 / #208). */
export function AgyTranscript({ entry, line, onBack }: { entry: AntigravitySessionEntry; line: string; onBack?: () => void }) {
  const { t } = useTranslation("common");
  const s = entry.session!;
  const [events, setEvents] = useState<SessionEvent[]>([]);
  const [stats, setStats] = useState<AntigravitySessionStats>();
  const [more, setMore] = useState(false);
  const [error, setError] = useState("");
  const [read, setRead] = useState(false);
  const [highlightedSeq, setHighlightedSeq] = useState<string>("");
  const containerRef = useRef<HTMLDivElement>(null);
  // The scroller as an element too, for the rows' window (ReadRows); and the window's own ways, for a search hit.
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const scrollTo = useCallback((el: HTMLDivElement | null) => {
    containerRef.current = el;
    setScroller(el);
  }, []);
  const virtual = useRef<VirtualRows | null>(null);
  // first: the first event held when it was taken; the place is kept once an earlier page went before it (工单 #291 #15).
  const prependSnap = useRef<{ height: number; top: number; first: bigint } | null>(null);

  const page = useCallback(
    (beforeSeq: bigint) =>
      local.readAntigravitySession({ machineId: entry.machineId, sessionId: s.sessionId, beforeSeq, limit: pageSize, view: EventView.FULL }).then(
        (r) => {
          // An earlier page goes in once, before what is held (工单 #291 #15).
          if (beforeSeq === 0n) prependSnap.current = null;
          setEvents((old) => (beforeSeq > 0n ? withEarlier(old, r.events, beforeSeq) : r.events));
          if (r.stats) setStats(r.stats);
          setMore(r.hasMoreBefore);
          setError("");
          setRead(true);
        },
        (e) => ((prependSnap.current = null), setError(errorText(e)), setRead(true)),
      ),
    [entry.machineId, s.sessionId],
  );
  // One earlier page at a time: the button waits for it (工单 #291 #15).
  const [earlier, setEarlier] = useState(false);
  const earlierRef = useRef(false);
  const loadEarlier = () => {
    if (!events.length || earlierRef.current) return;
    const el = containerRef.current;
    if (el) prependSnap.current = { height: el.scrollHeight, top: el.scrollTop, first: events[0].seq };
    earlierRef.current = true;
    setEarlier(true);
    void page(events[0].seq).finally(() => ((earlierRef.current = false), setEarlier(false)));
  };

  useEffect(() => {
    if (s.source) void page(0n);
  }, [page, s.source, s.lastActivityAt?.seconds]);

  // Worked out again only as events come, not as the page around them draws again (工单 #291 #31).
  const items = useMemo(() => transcript(events, false), [events]);
  // Rows that draw nothing left out (an empty row would still take a gap).
  const rows = useMemo(() => readRows(items).filter((r) => agyDraws(r) && turnShows(r)), [items]);
  // Opens at its end and follows what comes in while there; read above, it stays, and the way back counts what came
  // (工单 #241).
  const follow = useFollowEnd(containerRef, useMemo(() => followRows(items), [items]));
  useLayoutEffect(() => {
    const el = containerRef.current;
    const snap = prependSnap.current;
    if (el && snap && events.length && events[0].seq !== snap.first) {
      el.scrollTop = el.scrollHeight - snap.height + snap.top;
      prependSnap.current = null;
      return;
    }
    follow.stick();
  }, [events]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    const el = containerRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => follow.stick());
    ro.observe(el);
    if (el.firstElementChild) ro.observe(el.firstElementChild);
    return () => ro.disconnect();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // Jump to search hit when opened from AgySearchBox (#208).
  const [jumpTick, setJumpTick] = useState(0);
  useEffect(() => subscribeSessionJump(() => setJumpTick((x) => x + 1)), []);
  useEffect(() => {
    if (!read || items.length === 0) return;
    const target = consumeSessionJump(s.sessionId);
    if (!target) return;
    // By the rows, not what is drawn: the hit may be outside the rows' window (工单 #291 #31), which draws it first.
    let key: string | undefined;
    if (target.eventSeq && target.eventSeq > 0n) key = rows.find((r) => r.key === String(target.eventSeq) && r.kind !== "turn")?.key;
    if (!key && target.turn && target.turn > 0) {
      const users = rows.filter((r) => r.kind === "user");
      key = users[Math.min(users.length - 1, target.turn - 1)]?.key;
    }
    if (key) {
      setHighlightedSeq(key);
      // Taken to the hit: no longer following the end.
      follow.atEnd.current = false;
      virtual.current?.scrollToKey(key, { block: "center", smooth: false });
      const timer = setTimeout(() => setHighlightedSeq(""), 2400);
      return () => clearTimeout(timer);
    }
  }, [read, items.length, s.sessionId, jumpTick]); // eslint-disable-line react-hooks/exhaustive-deps
  const row = useCallback(
    ({ it, previous, end }: ReadRow) => {
      const seqStr = String(it.seq);
      const jumpCls = highlightedSeq === seqStr ? " agy-jump-hit" : "";
      switch (it.kind) {
        case "turn":
          return <TimeLine at={it.at} previous={previous} />;
        case "user":
          return (
            <div data-event-seq={seqStr} className={`dsh-msg user${jumpCls}`}>
              <UserBubble text={it.text} at={it.at} />
            </div>
          );
        case "agent":
          return (
            <div data-event-seq={seqStr} className={jumpCls ? `agy-ev${jumpCls}` : undefined}>
              <AgentText text={it.text} end={end} at={it.at} seq={it.seq} />
            </div>
          );
        case "tool":
          return (
            <div data-event-seq={seqStr} className={jumpCls ? `agy-ev${jumpCls}` : undefined}>
              <ToolRow call={it.call} result={it.result} />
            </div>
          );
        case "turnEnd":
          if (isInterruption(it.end.failure)) {
            return (
              <p data-event-seq={seqStr} className="dsh-msg end tnote">
                {t("dsh.turnStopped")}
              </p>
            );
          }
          return it.end.isError ? (
            <div data-event-seq={seqStr}>
              <FailLine
                id={`agy:${s.sessionId}:${seqStr}`}
                title={it.end.failure ? failureHeadline(it.end.failure.kind, "Antigravity", it.end.failure.provider) : t("dsh.turnFailed")}
                message={it.end.failure?.message ?? ""}
              />
            </div>
          ) : null;
        case "error":
          if (isInterruption(it.error.failure)) {
            return (
              <p data-event-seq={seqStr} className="dsh-msg end tnote">
                {t("dsh.turnStopped")}
              </p>
            );
          }
          return (
            <div data-event-seq={seqStr}>
              <FailLine
                id={`agy:${s.sessionId}:${seqStr}`}
                title={it.error.failure ? failureHeadline(it.error.failure.kind, "Antigravity", it.error.failure.provider) : t("dsh.turnFailed")}
                message={it.error.message || it.error.failure?.message || ""}
              />
            </div>
          );
        default:
          return null;
      }
    },
    [t, highlightedSeq, s.sessionId],
  );

  const shortMeta = [line, s.source === "transcript" ? t("agy.fromTranscript") : ""].filter(Boolean).join(" · ");
  const fullMeta = [shortMeta, s.cwd].filter(Boolean).join(" · ");
  // 「状态 · 模型 · 项目」 (统一稿 B): an archive conversation has ended; one it can't read says so, in red.
  const state = s.source ? t("dsh.ended") : t("agy.unreadable");
  const headLine = [state, s.model ? modelTitle(s.model) : "", s.source ? t("agy.turns", { count: s.turns }) : "", baseName(s.cwd)].filter(Boolean).join(" · ");
  return (
    <>
      <SessionHead
        className="conv-head dsh-head"
        agent="antigravity"
        dot={<i className={`dsh-dot ${agyDot(entry)}`} role="img" aria-label={state} />}
        title={s.title || s.sessionId}
        line={headLine}
        lineTitle={fullMeta}
        machineId={entry.machineId}
        back={onBack && { to: t("own.back"), onClick: onBack }}
      />
      <ContextStrip path={s.cwd} tag={t("readOnly.tag")} />
      <div className="dsh-scroll" ref={scrollTo}>
        <div className="dsh-col" role="log" aria-label={s.title || s.sessionId}>
          {stats && <StatsLine stats={stats} onPress={() => (follow.atEnd.current = false)} />}
          {!s.source ? (
            <p className="dsh-msg end err">{t("agy.unreadableNote", { why: s.error })}</p>
          ) : (
            <>
              {s.error && <p className="dsh-msg end err">{s.error}</p>}
              {error && <p className="dsh-msg end err">{error}</p>}
              {more && (
                <button type="button" className="btn sm dsh-earlier" onClick={loadEarlier} disabled={earlier} aria-busy={earlier}>
                  {t("dsh.earlier")}
                </button>
              )}
              {/* Only the rows near what is in sight drawn (工单 #291 #31). */}
              <ReadRows scroller={scroller} rows={rows} row={row} virtual={virtual} />
              {read && items.length === 0 && !error && <p className="dsh-empty">{t("dsh.empty")}</p>}
            </>
          )}
        </div>
        <ToBottomStick follow={follow} />
      </div>
      <Foot entry={entry} />
    </>
  );
}

/**
 * The ledger as one line over the conversation: what is looked for most, and what is wrong with it; the card opens from
 * it. onPress: the page stops following its end, so that the card opened stays in sight.
 */
function StatsLine({ stats, onPress }: { stats: AntigravitySessionStats; onPress: () => void }) {
  const { t } = useTranslation("common");
  return (
    <More
      className="agy-stats-line"
      label={t("agy.stats.open")}
      onPress={onPress}
      line={
        <>
          {`${t("agy.stats.cacheHit")} ${stats.cacheHitPercent.toFixed(1)}% · ${t("agy.stats.cost")} $${stats.referenceCostUsd.toFixed(4)}`}
          {stats.cacheAnomalyCount > 0 && <span className="warn"> · {t("agy.stats.anomalies", { count: stats.cacheAnomalyCount })}</span>}
        </>
      }
    >
      <AgySessionStatsPanel stats={stats} />
    </More>
  );
}

/** Whether a row of an Antigravity conversation draws anything: a turn that ended well needs no line. */
function agyDraws({ it }: ReadRow): boolean {
  if (it.kind === "turnEnd") return isInterruption(it.end.failure) || it.end.isError;
  return it.kind === "turn" || it.kind === "user" || it.kind === "agent" || it.kind === "tool" || it.kind === "error";
}

/**
 * Detailed session-level & per-turn token, prompt-cache, compaction, latency,
 * warmup and reference-cost ledger (工单 #208).
 */
export function AgySessionStatsPanel({ stats, defaultOpen = false }: { stats: AntigravitySessionStats; defaultOpen?: boolean }) {
  const { t } = useTranslation("common");
  const ctxUsed = Number(stats.contextUsedTokens);
  const ctxMax = Number(stats.contextMaxTokens);
  const ctxPct = ctxMax > 0 && ctxUsed > 0 ? Math.min(100, Math.round((ctxUsed / ctxMax) * 100)) : 0;
  const tps = formatTokPerSec(stats.tokensPerSecond);
  const peakTps = formatTokPerSec(stats.peakTokensPerSecond);
  const avgTtft = Number(stats.avgTtftMs);

  const anomalyLabel = (anomaly: string, gapMs: bigint) => {
    if (!anomaly) return "";
    const gap = gapMs > 0n ? durationText(Number(gapMs)) : "—";
    if (anomaly === "cleared" || anomaly === "dropped" || anomaly === "missed") {
      return t(`agy.stats.anomaly.${anomaly}`, { gap });
    }
    return `${anomaly} (${gap})`;
  };

  return (
    <section className="agy-stats-card" data-testid="agy-session-stats" aria-label={t("agy.stats.title")}>
      <div className="agy-stats-head">
        <b>{t("agy.stats.title")}</b>
        <span className="muted">
          {[stats.model ? modelTitle(stats.model) : "", stats.source ? t("agy.stats.source", { source: stats.source }) : ""].filter(Boolean).join(" · ")}
        </span>
      </div>

      {(ctxUsed > 0 || ctxMax > 0 || stats.contextCategories.length > 0) && (
        <div className="agy-stats-ctx">
          <div className="agy-stats-ctx-top">
            <span>{t("agy.stats.context")}</span>
            <b className="mono">
              {ctxUsed > 0 && ctxMax > 0
                ? `${formatCompactTokens(ctxUsed)} / ${formatContextWindow(ctxMax)} (${ctxPct}%)`
                : ctxUsed > 0
                  ? `${formatCompactTokens(ctxUsed)} tok`
                  : formatContextWindow(ctxMax)}
            </b>
          </div>
          {ctxMax > 0 && ctxUsed > 0 && (
            <div className="agy-ctx-bar" aria-hidden="true">
              <i style={{ width: `${ctxPct}%` }} />
            </div>
          )}
          {stats.contextCategories.length > 0 && (
            <div className="agy-cat-list">
              {stats.contextCategories.map((cat) => (
                <span key={cat.key} className="agy-cat-pill">
                  <span>{cat.label || cat.key}</span>
                  <b className="mono">
                    {cat.estimated ? "~" : ""}
                    {formatCompactTokens(Number(cat.tokens))}
                  </b>
                  {cat.estimated && <em>({t("agy.stats.estimated")})</em>}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      <div className="agy-stats-grid">
        <div className="agy-kpi">
          <small>{t("agy.stats.cacheHit")}</small>
          <b className="mono">{stats.cacheHitPercent.toFixed(1)}%</b>
          <span className="muted mono">
            {t("agy.stats.cacheRead")} {formatCompactTokens(Number(stats.cacheReadTokens))}
            {stats.cacheWriteTokens > 0n ? ` · ${t("agy.stats.cacheWrite")} ${formatCompactTokens(Number(stats.cacheWriteTokens))}` : ""}
          </span>
        </div>
        <div className="agy-kpi">
          <small>{t("agy.stats.uncachedIn")} / {t("agy.stats.output")}</small>
          <b className="mono">
            {formatCompactTokens(Number(stats.uncachedInputTokens))} / {formatCompactTokens(Number(stats.outputTokens))}
          </b>
          {stats.thinkingTokens > 0n && (
            <span className="muted mono">{t("agy.stats.thinking")} {formatCompactTokens(Number(stats.thinkingTokens))}</span>
          )}
        </div>
        <div className="agy-kpi">
          <small>{t("agy.stats.throughput")}</small>
          <b className="mono">{tps ? `${tps} tok/s` : "—"}</b>
          <span className="muted mono">
            {[
              peakTps ? t("agy.stats.peakTps", { tps: peakTps }) : "",
              avgTtft > 0 ? `${t("agy.stats.ttft")} ${avgTtft >= 1000 ? `${(avgTtft / 1000).toFixed(2)}s` : `${avgTtft}ms`}` : "",
            ]
              .filter(Boolean)
              .join(" · ")}
          </span>
        </div>
        <div className="agy-kpi">
          <small>{t("agy.stats.cost")}</small>
          <b className="mono">${stats.referenceCostUsd.toFixed(4)}</b>
          <span className="muted">
            {t("agy.stats.compactions")} {stats.compactionCount}
          </span>
        </div>
      </div>

      {(stats.compactions.length > 0 || stats.warmupCount > 0 || stats.cacheAnomalyCount > 0) && (
        <div className="agy-stats-badges">
          {stats.warmupCount > 0 && (
            <span className="agy-badge">
              {t("agy.stats.warmups")}:{" "}
              <b className="mono">
                {t("agy.stats.warmupSummary", {
                  count: stats.warmupCount,
                  inTokens: formatCompactTokens(Number(stats.warmupInputTokens)),
                  outTokens: formatCompactTokens(Number(stats.warmupOutputTokens)),
                })}
              </b>
            </span>
          )}
          {stats.compactions.map((cp) => (
            <span key={cp.stepIndex} className={`agy-badge ${cp.active ? "active" : ""}`}>
              {t("agy.stats.compactionStep", { step: cp.stepIndex, tokens: formatCompactTokens(Number(cp.summaryTokensEst)) })}
              {cp.active ? ` · ${t("agy.stats.compactionActive")}` : ""}
            </span>
          ))}
          {stats.cacheAnomalyCount > 0 && (
            <span className="agy-badge warn">{t("agy.stats.anomalies", { count: stats.cacheAnomalyCount })}</span>
          )}
        </div>
      )}

      {stats.turns.length > 0 && (
        <details className="fold agy-turns-fold" open={defaultOpen || stats.cacheAnomalyCount > 0}>
          <summary>{t("agy.stats.turnsTitle", { count: stats.turns.length })}</summary>
          <div className="agy-turns-wrap">
            <table className="agy-turns-tbl">
              <thead>
                <tr>
                  <th>{t("agy.stats.colTurn")}</th>
                  <th>{t("agy.stats.colModel")}</th>
                  <th>{t("agy.stats.colCtx")}</th>
                  <th>{t("agy.stats.colUncached")}</th>
                  <th>{t("agy.stats.colCache")}</th>
                  <th>{t("agy.stats.colOut")}</th>
                  <th>{t("agy.stats.colPerf")}</th>
                  <th>{t("agy.stats.colCost")}</th>
                  <th>{t("agy.stats.colNote")}</th>
                </tr>
              </thead>
              <tbody>
                {stats.turns.map((tr, i) => {
                  const hasAnomaly = tr.cacheAnomaly !== "";
                  const trTps = formatTokPerSec(tr.tokensPerSecond);
                  const ttft = Number(tr.ttftMs);
                  return (
                    <tr key={`${tr.turn}:${tr.stepIndex}:${i}`} className={hasAnomaly ? "anomaly" : undefined}>
                      <td className="mono">
                        #{tr.turn || i + 1}
                        {tr.stepIndex > 0 ? <span className="muted"> · s{tr.stepIndex}</span> : null}
                      </td>
                      <td>{tr.model ? modelTitle(tr.model) : "—"}</td>
                      <td className="mono">{tr.contextTokens > 0n ? formatCompactTokens(Number(tr.contextTokens)) : "—"}</td>
                      <td className="mono">{formatCompactTokens(Number(tr.uncachedInputTokens))}</td>
                      <td className="mono">
                        {formatCompactTokens(Number(tr.cacheReadTokens))}
                        {tr.cacheHitPercent > 0 ? <span className="muted"> ({Math.round(tr.cacheHitPercent)}%)</span> : null}
                      </td>
                      <td className="mono">
                        {formatCompactTokens(Number(tr.outputTokens))}
                        {tr.thinkingTokens > 0n ? <span className="muted"> +{formatCompactTokens(Number(tr.thinkingTokens))}</span> : null}
                      </td>
                      <td className="mono">
                        {[ttft > 0 ? `${ttft}ms` : "", trTps ? `${trTps}/s` : ""].filter(Boolean).join(" · ") || "—"}
                      </td>
                      <td className="mono">${tr.costUsd.toFixed(4)}</td>
                      <td>
                        {hasAnomaly ? (
                          <span className="agy-anomaly-pill">{anomalyLabel(tr.cacheAnomaly, tr.gapMs)}</span>
                        ) : (
                          "—"
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </details>
      )}
    </section>
  );
}

/**
 * Cross-session full-text search across Antigravity sessions (app archive + Aide sessions, 工单 #208).
 */
export function AgySearchBox({ b, onPicked }: { b: Bot; onPicked?: () => void }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [query, setQuery] = useState("");
  const [scope, setScope] = useState<"all" | "text" | "code">("all");
  const [hits, setHits] = useState<AntigravitySearchHitEntry[]>([]);
  const [searching, setSearching] = useState(false);
  const [err, setErr] = useState("");
  const reqId = useRef(0);

  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setHits([]);
      setSearching(false);
      setErr("");
      return;
    }
    const cur = ++reqId.current;
    setSearching(true);
    const timer = setTimeout(() => {
      local
        .searchAntigravitySessions({ machineId: b.machineId, query: q, scope, limit: 24 })
        .then(
          (res) => {
            if (cur !== reqId.current) return;
            setHits(res.hits);
            setErr("");
            setSearching(false);
          },
          (e) => {
            if (cur !== reqId.current) return;
            setErr(errorText(e));
            setSearching(false);
          },
        );
    }, 180);
    return () => clearTimeout(timer);
  }, [b.machineId, query, scope]);

  const openHit = (entry: AntigravitySearchHitEntry) => {
    const hit = entry.hit;
    if (!hit) return;
    setPendingSessionJump({
      sessionId: hit.sessionId,
      eventSeq: hit.eventSeq > 0n ? hit.eventSeq : undefined,
      turn: hit.turn > 0 ? hit.turn : undefined,
      stepIndex: hit.stepIndex > 0 ? hit.stepIndex : undefined,
      nonce: Date.now(),
    });
    if (hit.isAppSession) {
      st.set({ selection: { kind: "bot", key: b.key, native: hit.sessionId } });
    } else {
      st.select(hit.sessionId);
    }
    onPicked?.();
  };

  return (
    <div className="agy-search" data-testid="agy-search-box">
      <div className="agy-search-bar">
        <Icon name="search" className="sm muted" />
        <input
          type="search"
          className="agy-search-in"
          value={query}
          placeholder={t("agy.searchPlaceholder")}
          aria-label={t("agy.searchPlaceholder")}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => e.key === "Escape" && query && (e.preventDefault(), setQuery(""))}
        />
        {query && (
          <button type="button" className="tb" aria-label={t("agy.searchClear")} onClick={() => setQuery("")}>
            <Icon name="x" className="sm" />
          </button>
        )}
        <Segmented
          className="agy-search-seg"
          label={t("agy.searchScopeLabel")}
          value={scope}
          onChange={setScope}
          options={(["all", "text", "code"] as const).map((sc) => ({ value: sc, label: t(`agy.searchScope.${sc}`) }))}
        />
      </div>
      {query.trim() !== "" && (
        <div className="agy-search-res" role="listbox">
          {searching && <div className="agy-search-note muted">{t("agy.searching")}</div>}
          {err && <div className="agy-search-note err">{err}</div>}
          {!searching && !err && hits.length === 0 && (
            <div className="agy-search-note muted">{t("agy.searchEmpty", { query: query.trim() })}</div>
          )}
          {hits.map((entry, idx) => {
            const h = entry.hit!;
            return (
              <button
                key={`${h.sessionId}:${String(h.eventSeq)}:${h.stepIndex}:${idx}`}
                type="button"
                className="agy-hit"
                onClick={() => openHit(entry)}
              >
                <div className="agy-hit-top">
                  <span className={`agy-hit-src ${h.isAppSession ? "app" : "aide"}`}>
                    {t(h.isAppSession ? "agy.searchAppBadge" : "agy.searchAideBadge")}
                  </span>
                  <b>{h.title || h.sessionId}</b>
                  <span className="muted">
                    {[
                      h.turn > 0 ? t("agy.searchTurn", { turn: h.turn }) : "",
                      h.stepIndex > 0 ? t("agy.searchStep", { step: h.stepIndex }) : "",
                      h.kind,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                </div>
                <div className="agy-hit-snip">{renderHighlightedSnippet(h.snippet, h.matchIndex, h.matchLength, query.trim())}</div>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

function renderHighlightedSnippet(snippet: string, matchIndex: number, matchLength: number, query: string) {
  if (matchLength > 0 && matchIndex >= 0 && matchIndex + matchLength <= snippet.length) {
    return (
      <>
        {snippet.slice(0, matchIndex)}
        <mark>{snippet.slice(matchIndex, matchIndex + matchLength)}</mark>
        {snippet.slice(matchIndex + matchLength)}
      </>
    );
  }
  const idx = query ? snippet.toLowerCase().indexOf(query.toLowerCase()) : -1;
  if (idx >= 0) {
    return (
      <>
        {snippet.slice(0, idx)}
        <mark>{snippet.slice(idx, idx + query.length)}</mark>
        {snippet.slice(idx + query.length)}
      </>
    );
  }
  return snippet;
}

/**
 * The page's foot, in the message box's place: read only (统一稿 B), the whole of why on hover; beside it the way to go
 * on, in Antigravity's own Remote Control (工单 #186): its dashboard, or — once the owner pasted the address Remote
 * Control shows for this machine — straight into this conversation. Aide only opens the browser.
 */
function Foot({ entry }: { entry: AntigravitySessionEntry }) {
  const { t } = useTranslation("common");
  const [instance, setInstance] = useState(() => savedInstance(entry.machineId));
  const [pasting, setPasting] = useState(false);
  const [text, setText] = useState("");
  const [bad, setBad] = useState(false);
  const open = () => {
    window.aide?.openExternal(instance ? rcLink(instance, entry.session!.sessionId) : rcHome);
    if (!instance) setPasting(true);
  };
  const save = () => {
    const id = instanceFrom(text);
    setBad(!id);
    if (!id) return;
    saveInstance(entry.machineId, id);
    setInstance(id);
    setPasting(false);
    setText("");
  };
  return (
    <section className="agy-foot" aria-label={t("agy.rcTitle")}>
      <ReadOnlyFoot text={t("readOnly.agy")} title={t("agy.readOnly")}>
        <button className="btn sm primary" onClick={open}>
          {t("agy.rcOpen")}
        </button>
      </ReadOnlyFoot>
      <div className="agy-foot-more">
        {instance && (
          <span>
            {t("agy.rcDirect", { instance })}{" "}
            <button className="link" onClick={() => (saveInstance(entry.machineId, undefined), setInstance(undefined), setPasting(true))}>
              {t("agy.rcForget")}
            </button>
          </span>
        )}
        <More label={t("agy.rcHow")}>
          <p>{t("agy.rcNote")}</p>
        </More>
      </div>
      <Unfold show={!instance && pasting}>
        <p className="dsh-note">{t("agy.rcPasteNote", { name: entry.machineName || entry.machineId })}</p>
        <div className="agy-rc-acts">
          <input
            className="field"
            value={text}
            placeholder={t("agy.rcPastePlaceholder")}
            aria-label={t("agy.rcPastePlaceholder")}
            onChange={(e) => (setText(e.target.value), setBad(false))}
            onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), save())}
          />
          <button className="btn sm" disabled={!text.trim()} onClick={save}>
            {t("agy.rcSave")}
          </button>
        </div>
        {bad && (
          <p className="sheet-err" role="alert">
            {t("agy.rcBad")}
          </p>
        )}
      </Unfold>
    </section>
  );
}
