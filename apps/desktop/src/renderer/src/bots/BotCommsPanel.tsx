import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { agoText, allBots, dateOf } from "@aide/core";
import type { BotDirection } from "@aide/proto/identity";
import type { BotCommEntry } from "@aide/proto/local";
import { local } from "../api";
import { Icon } from "../icons";
import { errorText, useNow, useStore } from "../store";
import { useRoster } from "./Bots";
import "../workspaces.css";

/**
 * Bot-to-bot comms ledger & directional permission matrix (工单 #257).
 * - Ledger: who asked whom, content, delivery states (delivered/read/replied/offline/blocked), reply links.
 * - Matrix: directional sender -> receiver matrix (local + cross-machine), default open allow-all,
 *   1-click allow-all local + per-direction switches.
 */
export function BotCommsPanel() {
  const { t } = useTranslation("common");
  const st = useStore();
  const now = useNow(30_000);
  const bots = allBots(useRoster());
  const [tab, setTab] = useState<"ledger" | "matrix">("ledger");
  const [entries, setEntries] = useState<BotCommEntry[]>([]);
  const [disabled, setDisabled] = useState<BotDirection[]>([]);
  const [crossOnly, setCrossOnly] = useState(false);
  const [botFilter, setBotFilter] = useState("");
  const [busy, setBusy] = useState(false);

  const localMachine = st.machines.find((m) => m.local) ?? st.machines[0];

  const load = useCallback(async () => {
    setBusy(true);
    try {
      const [commsRes, dirRes] = await Promise.all([
        local.listBotComms({ botKey: botFilter, crossMachineOnly: crossOnly, limit: 100 }),
        local.getBotDirections({}),
      ]);
      setEntries(commsRes.entries);
      setDisabled(dirRes.disabled);
    } catch (e) {
      st.show(errorText(e));
    } finally {
      setBusy(false);
    }
  }, [botFilter, crossOnly, st]);

  useEffect(() => {
    void load();
  }, [load]);

  const disabledSet = useMemo(() => {
    const s = new Set<string>();
    for (const d of disabled) s.add(`${d.fromBotKey}->${d.toBotKey}`);
    return s;
  }, [disabled]);

  const toggleDirection = async (fromBotKey: string, toBotKey: string) => {
    const isOff = disabledSet.has(`${fromBotKey}->${toBotKey}`);
    try {
      const res = await local.setBotDirections(
        isOff ? { enable: [{ fromBotKey, toBotKey }] } : { disable: [{ fromBotKey, toBotKey }] },
      );
      setDisabled(res.disabled);
      st.show(t(isOff ? "botComms.directionEnabled" : "botComms.directionDisabled"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const allowAllLocal = async () => {
    if (!localMachine) return;
    try {
      const res = await local.setBotDirections({
        allowAllLocal: true,
        localMachineId: localMachine.machineId,
      });
      setDisabled(res.disabled);
      st.show(t("botComms.allowedAllLocal"));
    } catch (e) {
      st.show(errorText(e));
    }
  };

  const matrixBots = useMemo(
    () =>
      bots.slice(0, 14).map((b) => ({
        key: b.key,
        name: b.name,
        machineId: b.machineId ?? "",
      })),
    [bots],
  );

  return (
    <div className="ws-page">
      <header className="ws-head">
        <div>
          <h1>
            <Icon name="mail" className="sm" />
            {t("botComms.title")}
          </h1>
          <div className="ws-head-sub">{t("botComms.subtitle")}</div>
        </div>
        <div className="ws-head-acts">
          <div className="ws-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={tab === "ledger"}
              className={`ws-tab ${tab === "ledger" ? "on" : ""}`}
              onClick={() => setTab("ledger")}
            >
              {t("botComms.ledgerTab")} ({entries.length})
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "matrix"}
              className={`ws-tab ${tab === "matrix" ? "on" : ""}`}
              onClick={() => setTab("matrix")}
            >
              {t("botComms.matrixTab")} ({disabled.length} {t("botComms.offCount")})
            </button>
          </div>
          <button type="button" className="btn sm" disabled={busy} onClick={() => void load()}>
            <Icon name="retry" className="sm" />
            {t("botComms.refresh")}
          </button>
        </div>
      </header>

      <div className="ws-body">
        {tab === "ledger" ? (
          <>
            <div className="ws-row">
              <select
                className="field sm"
                aria-label={t("botComms.filterBot")}
                value={botFilter}
                onChange={(e) => setBotFilter(e.target.value)}
              >
                <option value="">{t("botComms.allBots")}</option>
                {bots.map((b) => (
                  <option key={b.key} value={b.key}>{b.name}</option>
                ))}
              </select>
              <label className="ws-row" style={{ fontSize: 12 }}>
                <input
                  type="checkbox"
                  checked={crossOnly}
                  onChange={(e) => setCrossOnly(e.target.checked)}
                />
                {t("botComms.crossMachineOnly")}
              </label>
            </div>

            {entries.length === 0 ? (
              <div className="ws-card">
                <span className="ws-head-sub">{t("botComms.empty")}</span>
              </div>
            ) : (
              entries.map((e) => {
                const at = dateOf(e.at);
                const state = e.deliveryState || "delivered";
                return (
                  <article key={e.messageId || `${e.fromBotKey}-${e.toBotKey}-${at?.getTime()}`} className="ws-card">
                    <div className="ws-row">
                      <b>{e.fromName || e.fromBotKey}</b>
                      <span className="ws-head-sub">→</span>
                      <b>{e.toName || e.toBotKey || "—"}</b>
                      <span className={`ws-badge ${state}`}>{t(`botComms.state.${state}`, { defaultValue: state })}</span>
                      {e.crossMachine && <span className="ws-badge">{t("botComms.crossMachine")}</span>}
                      {e.replyMessageIds.length > 0 && (
                        <span className="ws-badge replied">
                          {t("botComms.replies", { count: e.replyMessageIds.length })}
                        </span>
                      )}
                      {e.inReplyTo && <span className="ws-head-sub">↩ {e.inReplyTo.slice(0, 12)}</span>}
                      <span style={{ marginLeft: "auto" }} className="ws-head-sub">
                        {at ? agoText(at, now) : ""}
                      </span>
                    </div>
                    <div style={{ fontSize: 13, whiteSpace: "pre-wrap" }}>{e.text}</div>
                    <div className="ws-row">
                      {e.deliveryDetail && <span className="ws-head-sub">{e.deliveryDetail}</span>}
                      {e.sessionId && (
                        <button
                          type="button"
                          className="link sm"
                          onClick={() => st.set({ selection: { kind: "session", id: e.sessionId } })}
                        >
                          {t("botComms.openSession")}
                        </button>
                      )}
                      {e.roomId && (
                        <button
                          type="button"
                          className="link sm"
                          onClick={() =>
                            st.set({
                              selection: {
                                kind: "room",
                                machineId: e.fromMachineId || localMachine?.machineId || "",
                                roomId: e.roomId,
                              },
                            })
                          }
                        >
                          {t("botComms.openRoom")}
                        </button>
                      )}
                    </div>
                  </article>
                );
              })
            )}
          </>
        ) : (
          <>
            <div className="ws-card">
              <div className="ws-row" style={{ justifyContent: "space-between" }}>
                <div>
                  <b>{t("botComms.matrixHeading")}</b>
                  <div className="ws-head-sub">{t("botComms.matrixHint")}</div>
                </div>
                <button type="button" className="btn sm primary" onClick={() => void allowAllLocal()}>
                  <Icon name="shield" className="sm" />
                  {t("botComms.allowAllLocal")}
                </button>
              </div>
            </div>

            {matrixBots.length < 2 ? (
              <div className="ws-card">
                <span className="ws-head-sub">{t("botComms.needTwoBots")}</span>
              </div>
            ) : (
              <div className="ws-matrix-wrap">
                <table className="ws-matrix" aria-label={t("botComms.matrixTab")}>
                  <thead>
                    <tr>
                      <th>{t("botComms.senderReceiver")}</th>
                      {matrixBots.map((col) => (
                        <th key={col.key} title={col.key}>{col.name}</th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {matrixBots.map((row) => (
                      <tr key={row.key}>
                        <th title={row.key}>{row.name}</th>
                        {matrixBots.map((col) => {
                          if (row.key === col.key) {
                            return <td key={col.key} className="self">—</td>;
                          }
                          const allowed = !disabledSet.has(`${row.key}->${col.key}`);
                          return (
                            <td key={col.key}>
                              <button
                                type="button"
                                className={`btn sm ${allowed ? "primary" : ""}`}
                                aria-pressed={allowed}
                                title={`${row.name} → ${col.name}`}
                                onClick={() => void toggleDirection(row.key, col.key)}
                              >
                                {allowed ? t("botComms.allowed") : t("botComms.blocked")}
                              </button>
                            </td>
                          );
                        })}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
