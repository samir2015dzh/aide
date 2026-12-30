import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SessionStatus, type ListCheckpointsResponse, type Session } from "@aide/proto/session";
import { agoText, dateOf, displayTitle } from "@aide/core";
import { local } from "../api";
import { Icon } from "../icons";
import { useNow, useStore } from "../store";
import { confirmRollback } from "./actions";

/** The session's checkpoints as its machine lists them, read again as its turns end; undefined until they come. */
export function useCheckpoints(s: Session): [ListCheckpointsResponse | undefined, (d: ListCheckpointsResponse) => void] {
  const [data, setData] = useState<ListCheckpointsResponse>();
  const load = useCallback(() => {
    let active = true;
    local.listSessionCheckpoints({ sessionId: s.sessionId }).then(
      (res) => active && setData(res),
      () => {},
    );
    return () => {
      active = false;
    };
  }, [s.sessionId]);
  useEffect(() => load(), [load, s.progress?.turnCount, s.status]);
  return [data, setData];
}

/** Nothing to show of them but one line (none yet, or none kept here): a row of the settings' list, not a section (工单 #193). */
export function checkpointsLine(data: ListCheckpointsResponse | undefined): boolean {
  return !!data && (!data.enabled || (data.checkpoints.length === 0 && (data.canRollback || !data.rollbackRefusedReason)));
}

/** That one line, as a row of the settings' list. */
export function CheckpointsLine({ data }: { data: ListCheckpointsResponse }) {
  const { t } = useTranslation("session");
  return (
    <li>
      <Icon name="clock" />
      {data.enabled ? (
        <span className="dim" title={t("checkpoints.empty")}>{t("checkpoints.empty")}</span>
      ) : (
        <span className="dim" data-testid="checkpoints-disabled" title={data.disabledReason || t("checkpoints.disabled")}>{data.disabledReason || t("checkpoints.disabled")}</span>
      )}
    </li>
  );
}

/**
 * Per-turn workspace checkpoints stored under hidden git refs (工单 #113).
 * Shows each turn's checkpoint (turn number, timestamp, diff summary), allows
 * paired conversation + workspace rollback ("回到这个点") when supported by
 * the provider, explains explicitly when refused (provider lacks conversation
 * rollback), and lets the owner clear retained checkpoints manually. Disabled
 * (non-git / in-place) or none yet is one line in the settings' list instead.
 */
export function Checkpoints({ s, data, setData }: { s: Session; data: ListCheckpointsResponse; setData: (d: ListCheckpointsResponse) => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const now = useNow(30_000);
  const [busy, setBusy] = useState(false);

  const lastTurn = s.progress?.turnCount ?? 0;
  const idle = s.status === SessionStatus.IDLE || s.status === SessionStatus.CRASHED;

  const clearAll = async () => {
    setBusy(true);
    try {
      await st.run(async () => {
        const res = await local.clearSessionCheckpoints({ sessionId: s.sessionId, keepLatest: 0 });
        setData(await local.listSessionCheckpoints({ sessionId: s.sessionId }));
        st.show(t("checkpoints.cleared", { count: res.removed }));
      });
    } finally {
      setBusy(false);
    }
  };

  return (
    <aside className="insp" aria-label={t("checkpoints.title")}>
      <h3 className="insp-h">{t("checkpoints.title")}</h3>
        <>
          {!data.canRollback && data.rollbackRefusedReason && (
            <p className="dim" data-testid="checkpoints-refused">{data.rollbackRefusedReason}</p>
          )}
          {data.checkpoints.length === 0 ? (
            <p className="dim">{t("checkpoints.empty")}</p>
          ) : (
            <ul className="insp-facts cp-list">
              {[...data.checkpoints].reverse().map((cp) => {
                const at = cp.createdAt ? dateOf(cp.createdAt) : undefined;
                const diff = cp.diffStat;
                const summary = diff && (diff.filesChanged > 0 || diff.insertions > 0 || diff.deletions > 0)
                  ? `+${diff.insertions} -${diff.deletions}`
                  : cp.changed ? t("checkpoints.changed") : t("checkpoints.unchanged");
                const canGo = data.canRollback && idle && cp.turn < lastTurn;
                return (
                  <li key={cp.ref || cp.turn} className="cp-row" data-testid="checkpoint-row">
                    <div className="cp-text">
                      <div className="cp-head">
                        <b>{t("checkpoints.turn", { turn: cp.turn })}</b>
                        {at && <span className="dim"> · {agoText(at, now)}</span>}
                        <span className="dim"> · {summary}</span>
                      </div>
                      {cp.promptExcerpt && <div className="dim cp-excerpt" title={cp.promptExcerpt}>{cp.promptExcerpt}</div>}
                    </div>
                    {cp.turn < lastTurn && (
                      <button
                        className="btn"
                        disabled={!canGo}
                        title={!data.canRollback ? data.rollbackRefusedReason : !idle ? t("checkpoints.waitIdle") : t("checkpoints.restore")}
                        onClick={() => confirmRollback(st, s.sessionId, displayTitle(s), cp.turn, lastTurn)}
                      >
                        {t("checkpoints.restore")}
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, marginTop: 8 }}>
            {data.policy && (
              <span className="dim">
                {t("checkpoints.policy", { count: data.policy.maxCount, days: data.policy.maxAgeDays })}
              </span>
            )}
            {data.checkpoints.length > 0 && (
              <button className="link" disabled={busy} onClick={clearAll}>
                <Icon name="trash" className="sm" /> {t("checkpoints.clear")}
              </button>
            )}
          </div>
        </>
    </aside>
  );
}
