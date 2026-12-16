import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AboutWindow, UpdatesWindow, WhatsNewWindow } from "./update";
import { FirstRun, useFirstRunPending } from "./FirstRun";
import { Mark } from "@aide/ui";
import { clearPersonaCache } from "./bots/Bots";
import { Upgrade } from "./firstrun/SignIn";
import { MainWindow } from "./MainWindow";
import { SettingsWindow } from "./Settings";
import { AideProvider, errorText, useStore } from "./store";
import { guardLocalConversations } from "./session/outbox";
import { clearSentFiles } from "./session/sentFiles";
import { TrayPanel } from "./TrayPanel";

export function App() {
  // The menu bar panel gets what it shows from the main process, not from aided.
  if (location.hash === "#tray") return <TrayPanel />;
  if (location.hash === "#updates") return <UpdatesWindow />;
  if (location.hash === "#about") return <AboutWindow />;
  if (location.hash === "#whats-new") return <WhatsNewWindow />;
  const settings = location.hash.startsWith("#settings");
  return <AideProvider><AccountCacheGuard />{settings ? <SettingsWindow /> : <Root />}</AideProvider>;
}

/** Clears per-window in-memory caches (personas, picture blob URLs) when signing out or switching accounts. */
function AccountCacheGuard() {
  const st = useStore();
  const prevOwner = useRef<string | null>(null);
  useEffect(() => {
    const s = st.status;
    if (!s) return;
    const member = (s.initialized || s.machineOnly) && !s.signedOut && !s.removed && s.ownerId !== "";
    const cur = member ? s.ownerId : "";
    if (prevOwner.current !== null && prevOwner.current !== cur) {
      clearSentFiles();
      clearPersonaCache();
    }
    prevOwner.current = cur;
  }, [st.status]);
  return null;
}

/** First run until this device belongs to an owner and its first-run pages are done, then the main window. */
function Root() {
  const st = useStore();
  const firstRun = useFirstRunPending();
  // A machine only has the main window too; becoming one of the owner's devices too, logging in again.
  const member = st.status?.initialized === true || st.status?.machineOnly === true;
  const upgrading = st.upgrading && st.status?.machineOnly === true;
  const ready = member && !st.status?.removed && !st.status?.signedOut && !firstRun && !upgrading;
  // What this device keeps of conversations is the signed-in account's (工单 #115).
  useEffect(() => guardLocalConversations(st.status, clearPersonaCache), [st.status]);
  // The window takes its size once aided answers, and keeps it if it stops answering later.
  useEffect(() => {
    if (st.status) window.aide?.setWindowMode(ready ? "main" : "onboarding");
  }, [ready, st.status]);
  if (st.status === undefined) return <div className="empty drag"><Mark size={40} variant="seq" /></div>;
  if (st.status === null) return <DaemonUnavailable />;
  if (upgrading)
    return <Upgrade relay={st.status.relayUrl} cancel={() => st.set({ upgrading: false })} />;
  return ready ? <MainWindow /> : <FirstRun />;
}

function DaemonUnavailable() {
  const { t } = useTranslation("common");
  // The installed app's background service waits until the person allows it in System Settings › Login Items.
  const [approval, setApproval] = useState(false);
  // It usually answers within moments of starting; the explanation only if it doesn't.
  const [late, setLate] = useState(false);
  const [elapsed, setElapsed] = useState(0);
  const [restarting, setRestarting] = useState(false);
  const [restartErr, setRestartErr] = useState<{ reason: string; needsApproval?: boolean; canOpenLogs: boolean } | null>(null);
  useEffect(() => {
    window.aide?.daemonNeedsApproval().then(setApproval);
    const started = Date.now();
    const timer = setTimeout(() => {
      setLate(true);
      setElapsed(Math.max(1, Math.round((Date.now() - started) / 1000)));
    }, 2500);
    const tick = setInterval(() => {
      setElapsed(Math.max(1, Math.floor((Date.now() - started) / 1000)));
    }, 1000);
    return () => {
      clearTimeout(timer);
      clearInterval(tick);
    };
  }, []);
  const restart = async () => {
    if (restarting) return;
    setRestarting(true);
    setRestartErr(null);
    try {
      const res = await window.aide?.restartDaemon();
      if (res && !res.ok) {
        if (res.needsApproval) setApproval(true);
        // Its own words when it has them; a command's raw output goes to the log, never on the page (工单 #291 #17).
        const worded = (["daemon.needsApproval", "daemon.restartDev", "daemon.restartTimedOut", "daemon.restartFailed"] as const).map((k) => t(k));
        if (!worded.includes(res.reason)) console.warn("restart failed", res.reason);
        setRestartErr({ reason: worded.includes(res.reason) ? res.reason : t("daemon.restartFailed"), needsApproval: res.needsApproval, canOpenLogs: res.canOpenLogs });
      }
    } catch (e) {
      setRestartErr({ reason: errorText(e), canOpenLogs: true });
    } finally {
      setRestarting(false);
    }
  };
  return (
    <div className="empty drag" style={{ height: "100%" }}>
      <Mark size={40} variant="wait" />
      <b>{t("daemon.connecting")}</b>
      {approval ? (
        <>
          <span>{t("daemon.needsApproval")}</span>
          <button className="btn" onClick={() => window.aide?.openLoginItems()}>{t("daemon.openLoginItems")}</button>
        </>
      ) : (
        late && (
          <>
            <span>{t("daemon.noResponse")}</span>
            <span className="muted tnum" style={{ fontSize: 12 }}>{t("daemon.waitingFor", { seconds: elapsed })}</span>
            <div style={{ display: "flex", gap: 8, marginTop: 4 }}>
              <button className="btn primary" disabled={restarting} onClick={() => void restart()}>
                {restarting ? t("daemon.restarting") : t("daemon.restart")}
              </button>
              {restartErr?.canOpenLogs && (
                <button className="btn" onClick={() => window.aide?.openDaemonLogs()}>{t("daemon.openLogs")}</button>
              )}
            </div>
            {/* Red text in the error text colour, readable at 4.5:1 (工单 #291 #17). */}
            {restartErr && (
              <span role="alert" style={{ color: "var(--red-t)", maxWidth: 380, textAlign: "center" }}>{restartErr.reason}</span>
            )}
          </>
        )
      )}
    </div>
  );
}
