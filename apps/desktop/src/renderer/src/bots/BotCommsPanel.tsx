import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { agoText, allBots, dateOf } from "@aide/core";
import type { BotDirection } from "@aide/proto/identity";
import type { BotCommEntry } from "@aide/proto/local";
import { local } from "../api";
import { Icon } from "../icons";
import { Check, Picker, Segmented } from "../Picker";
import { Switch } from "../settings/common";
import { useNow, useStore } from "../store";
import { useRoster } from "./Bots";
import { ConfirmInline } from "../ConfirmInline";
import "../workspaces.css";

/**
 * Bot-to-bot comms ledger & directional permission matrix (工单 #257).
 * - Ledger: who asked whom, content, delivery states (delivered/read/replied/offline/blocked), reply links.
 * - Matrix: directional sender -> receiver matrix (local + cross-machine), default open allow-all,
 *   1-click allow-all local + per-direction switches (on = allowed, off = forbidden; 工单 #270 §5).
 * The page's head is the overview's: a large title and a line, the content 980 wide in the middle.
 */
/** The ledger's first read, and the most aided gives in one (it caps a limit at 200). */
const ledgerFirst = 100;
const ledgerMost = 200;
/** Past this many bots, the matrix says it scrolls. */
const matrixWide = 8;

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
  // The ledger reads the newest 100, then up to the 200 aided gives at most (工单 #291 #23).
  const [limit, setLimit] = useState(ledgerFirst);

  const localMachine = st.machines.find((m) => m.local) ?? st.machines[0];

  const load = useCallback(async () => {
    setBusy(true);
    try {
      const [commsRes, dirRes] = await Promise.all([
        local.listBotComms({ botKey: botFilter, crossMachineOnly: crossOnly, limit }),
        local.getBotDirections({}),
      ]);
      setEntries(commsRes.entries);
      setDisabled(dirRes.disabled);
    } catch (e) {
      st.fail(e);
    } finally {
      setBusy(false);
    }
    // Read again as the sessions and machines change: what bots say to each other shows without asking.
  }, [botFilter, crossOnly, limit, st.sessions, st.machines, st.fail]);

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
      st.fail(e);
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
      st.fail(e);
    }
  };

  // Every bot, the table scrolling sideways past the page's width (工单 #291 #23: it showed the first 14 only).
  const matrixBots = useMemo(
    () =>
      bots.map((b) => ({
        key: b.key,
        name: b.name,
        machineId: b.machineId ?? "",
      })),
    [bots],
  );
  // The directions between this machine's bots now off: what allowing them all overrides (工单 #291 #13).
  const localKeys = new Set(matrixBots.filter((b) => b.machineId === localMachine?.machineId).map((b) => b.key));
  const localOff = disabled.filter((d) => localKeys.has(d.fromBotKey) && localKeys.has(d.toBotKey)).length;

  return (
    <div className="ws-page">
      <header className="ws-head">
        <div>
          <h1>{t("botComms.title")}</h1>
          <div className="ws-head-sub">{t("botComms.subtitle")}</div>
        </div>
        <div className="ws-head-acts">
          {/* Switching view: the one segmented control, each count a gray badge in its segment (C 桌面分段). */}
          <Segmented
            label={t("botComms.view")}
            value={tab}
            onChange={setTab}
            options={[
              { value: "ledger", label: t("botComms.ledgerTab"), count: entries.length },
              { value: "matrix", label: t("botComms.matrixTab"), count: disabled.length, title: t("botComms.offCount", { count: disabled.length }) },
            ]}
          />
          <button type="button" className="tb" title={t("botComms.refresh")} aria-label={t("botComms.refresh")} disabled={busy} onClick={() => void load()}>
            <Icon name="retry" />
          </button>
        </div>
      </header>

      <div className="ws-body">
        {tab === "ledger" ? (
          <>
            <div className="ws-row">
              <Picker
                size="sm"
                label={t("botComms.filterBot")}
                value={botFilter}
                onChange={setBotFilter}
                options={[{ value: "", label: t("botComms.allBots") }, ...bots.map((b) => ({ value: b.key, label: b.name }))]}
              />
              <label className="cb-line">
                <Check on={crossOnly} label={t("botComms.crossMachineOnly")} set={setCrossOnly} />
                <span>{t("botComms.crossMachineOnly")}</span>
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
            {entries.length >= limit &&
              (limit < ledgerMost ? (
                <button type="button" className="btn sm" style={{ alignSelf: "center" }} disabled={busy} onClick={() => setLimit(ledgerMost)}>
                  {t("botComms.more")}
                </button>
              ) : (
                <span className="ws-head-sub" style={{ alignSelf: "center" }}>{t("botComms.capped", { count: ledgerMost })}</span>
              ))}
          </>
        ) : (
          <>
            <div className="ws-card">
              <div className="ws-row" style={{ justifyContent: "space-between" }}>
                <div>
                  <b>{t("botComms.matrixHeading")}</b>
                  <div className="ws-head-sub">{t("botComms.matrixHint")}</div>
                </div>
                {/* Over directions turned off, it asks first: it turns them back on (工单 #291 #13). */}
                {localOff > 0 ? (
                  <ConfirmInline
                    className="btn sm"
                    label={
                      <>
                        <Icon name="shield" className="sm" />
                        {t("botComms.allowAllLocal")}
                      </>
                    }
                    ask={t("botComms.allowAllAsk", { count: localOff })}
                    confirm={t("botComms.allowAllConfirm")}
                    run={allowAllLocal}
                  />
                ) : (
                  <button type="button" className="btn sm" onClick={() => void allowAllLocal()}>
                    <Icon name="shield" className="sm" />
                    {t("botComms.allowAllLocal")}
                  </button>
                )}
              </div>
            </div>

            {matrixBots.length < 2 ? (
              <div className="ws-card">
                <span className="ws-head-sub">{t("botComms.needTwoBots")}</span>
              </div>
            ) : (
              <div className="ws-matrix-wrap">
                {matrixBots.length > matrixWide && <p className="ws-head-sub" style={{ margin: "10px 12px 0" }}>{t("botComms.matrixAll", { count: matrixBots.length })}</p>}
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
                        {/* The sender's name stays in view as the table scrolls sideways. */}
                        <th title={row.key} style={{ position: "sticky", left: 0, background: "var(--win2)", zIndex: 1 }}>{row.name}</th>
                        {matrixBots.map((col) => {
                          if (row.key === col.key) {
                            return <td key={col.key} className="self">—</td>;
                          }
                          const allowed = !disabledSet.has(`${row.key}->${col.key}`);
                          return (
                            <td key={col.key}>
                              <Switch on={allowed} label={`${row.name} → ${col.name}`} set={() => void toggleDirection(row.key, col.key)} />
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
