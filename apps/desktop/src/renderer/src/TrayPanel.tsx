import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TrayAction, TrayView } from "../../shared/bridge";
import { i18n } from "../../shared/i18n";
import { Mark } from "@aide/ui";
import { Icon } from "./icons";
import { platform } from "./platform";

/**
 * The menu bar panel (#tray): Aide and whether agents can reach this Mac,
 * how many sessions need the owner and how many run (each opens the first
 * one), the device operating this Mac's screen while one does, with Stop,
 * then the main window, settings and quit. The main process works out
 * what it shows (main/tray.ts).
 */
export function TrayPanel() {
  const { t } = useTranslation("common");
  const [v, setV] = useState<TrayView | null>(null);
  const [restarting, setRestarting] = useState(false);
  const [restartErr, setRestartErr] = useState<{ reason: string; needsApproval?: boolean; canOpenLogs: boolean } | null>(null);
  const [recovered, setRecovered] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (platform === "mac") document.documentElement.classList.add("vibrant");
    window.aide?.trayView().then(setV);
    return window.aide?.onTrayView((next) => {
      setV(next);
      if (next.state !== "daemon") setRestartErr(null);
    });
  }, []);
  const restartDaemon = async () => {
    if (restarting) return;
    setRestarting(true);
    setRestartErr(null);
    setRecovered(false);
    try {
      const res = await window.aide?.restartDaemon();
      if (res?.ok) {
        setRecovered(true);
        const latest = await window.aide?.trayView();
        if (latest) setV(latest);
      } else if (res) {
        setRestartErr({ reason: res.reason, needsApproval: res.needsApproval, canOpenLogs: res.canOpenLogs });
      }
    } catch (e) {
      // Never the exception's own text (工单 #223, #235): what it means; its detail is in the logs it offers to open.
      console.warn("restart failed", e);
      setRestartErr({ reason: i18n.t("common:errorUnexpected"), canOpenLogs: true });
    } finally {
      setRestarting(false);
    }
  };
  // The window takes the panel's height.
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => window.aide?.traySize(el.offsetHeight));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const go = (a: TrayAction) => window.aide?.trayAction(a);
  const ok = v?.state === "ok";
  const ready = v?.state === "ok" || v?.state === "down";
  return (
    <div className="tp" ref={box}>
      <div className="tp-head">
        <Mark size={18} />
        <span className="tp-word">Aide</span>
        {v && (
          <span className={`tp-chip ${ok ? "" : "off"}`} role="status">
            <i />
            {chip(v)}
          </span>
        )}
      </div>
      <div className="tp-line"><span key={v?.state} className="swap">{v ? line(v) : ""}</span></div>
      {v?.state === "daemon" && (
        <div className="tp-daemon">
          <button className="tp-restart" disabled={restarting} onClick={() => void restartDaemon()}>
            {restarting ? t("daemon.restarting") : t("daemon.restart")}
          </button>
          {restartErr && (
            <div className="tp-err" role="alert">
              <span>{restartErr.reason}</span>
              <div className="tp-err-actions">
                {restartErr.needsApproval && (
                  <button className="tp-link" onClick={() => window.aide?.openLoginItems()}>{t("daemon.openLoginItems")}</button>
                )}
                {restartErr.canOpenLogs && (
                  <button className="tp-link" onClick={() => window.aide?.openDaemonLogs()}>{t("daemon.openLogs")}</button>
                )}
              </div>
            </div>
          )}
        </div>
      )}
      {recovered && v && v.state !== "daemon" && (
        <div className="tp-recovered" role="status">{t("daemon.restarted")}</div>
      )}
      {ready && v && (
        <div className="tp-tiles">
          <Tile n={v.attention} label={t("tray.attention")} hot onClick={() => go("attention")} />
          <Tile n={v.running} label={t("tray.running")} onClick={() => go("running")} />
        </div>
      )}
      {v?.update && (
        <button className="tp-update" onClick={() => go("install")}>
          {t("tray.update", { version: v.update })}
        </button>
      )}
      <div className="tp-foot">
        <button className="tp-open" onClick={() => go("open")}>{t("tray.open")}</button>
        <button className="tp-ico" aria-label={t("tray.settings")} title={t("tray.settingsTitle")} onClick={() => go("settings")}>
          <Icon name="gear" />
        </button>
        <button className="tp-ico" aria-label={t("tray.quit")} title={t("tray.quit")} onClick={() => go("quit")}>
          <Icon name="power" />
        </button>
      </div>
    </div>
  );
}

function Tile({ n, label, hot, onClick }: { n: number; label: string; hot?: boolean; onClick: () => void }) {
  return (
    <button className={`tp-tile ${n === 0 ? "zero" : hot ? "hot" : ""}`} aria-label={`${label} ${n}`} onClick={onClick}>
      <span className="tp-n">{n}</span>
      <span className="tp-k">
        {label}
        <Icon name="chevR" className="sm" />
      </span>
    </button>
  );
}

function chip(v: TrayView): string {
  return i18n.t(`common:tray.chip.${v.state}`);
}

/** What the state means for the owner's agents. */
function line(v: TrayView): string {
  switch (v.state) {
    case "ok":
      return v.online ? i18n.t("common:tray.online", { count: v.online }) : i18n.t("common:tray.noneOnline");
    case "down":
      return i18n.t("common:tray.down");
    case "setup":
      return i18n.t("common:tray.setup");
    case "daemon":
      return i18n.t("common:tray.daemon");
  }
}
