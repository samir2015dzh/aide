import { useState } from "react";
import { useTranslation } from "react-i18next";
import { DSHBridgeInstallState, type DSHBridgeInstall, type PrepareDSHBridgeResponse } from "@aide/proto/machine";
import { local } from "../api";
import { More } from "../Fold";
import { errorText } from "../store";

/**
 * Installing the bridge plugin (工单 #59): one button hands it to DSH on that machine, which installs it, finds and
 * clears what stops it, restarts DSH Desktop and tells Aide how it went; the row above follows by itself. One line and
 * its button; why, what it does and where are behind 为什么…. The way by hand (prepare the package, install it in DSH
 * Desktop's Plugins page) stays, folded, for when DSH can't do it.
 */
export function Install({ machineId, onPrepared, packagePath, install, reinstall = false, said = true, why = "" }: {
  machineId: string; onPrepared?: () => void; packagePath?: string; install?: DSHBridgeInstall;
  /** It is installed and does not come up (工单 #307), said above: installing it again, whatever its last install came to. */
  reinstall?: boolean;
  /** The row above already says how the install goes (the Connect page); false: this says it. */
  said?: boolean;
  /** What is wrong and why this mends it, for its 为什么…; "" where that is said above already, and it is 说明…. */
  why?: string;
}) {
  const { t } = useTranslation("common");
  const [prepared, setPrepared] = useState<PrepareDSHBridgeResponse>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const handOver = () => {
    setBusy(true);
    setError("");
    local.installDSHBridge({ machineId }).then(
      () => (setBusy(false), onPrepared?.()),
      (e) => (setError(errorText(e)), setBusy(false)),
    );
  };
  const prepare = () => {
    setBusy(true);
    setError("");
    local.prepareDSHBridge({ machineId }).then(
      (r) => (setPrepared(r), setBusy(false), onPrepared?.()),
      (e) => (setError(errorText(e)), setBusy(false)),
    );
  };
  const at = install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RUNNING;
  const pkg = prepared?.packagePath ?? packagePath;
  const state = !said && !reinstall && install && install.state !== DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_DONE
    ? t(`dsh.install.state.${DSHBridgeInstallState[install.state]}`, { defaultValue: "" }) + install.reason
    : "";
  return (
    <div className="dsh-install" role="region" aria-label={t("dsh.install.title")}>
      {state && <p className={`dsh-install-state ${install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED ? "warn" : ""}`} role="status">{state}</p>}
      <div className="conn-acts">
        {!at && (
          <button className="btn sm primary" onClick={handOver} disabled={busy}>
            {busy ? t("dsh.install.handing") : reinstall ? t("dsh.install.reinstall") : install?.state === DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED ? t("dsh.install.again") : t("dsh.install.handOver")}
          </button>
        )}
        {install?.sessionId && (
          <button className="btn sm" onClick={() => window.aide?.showInMain({ session: install.sessionId })}>{t("dsh.install.openTask")}</button>
        )}
      </div>
      {/* What it does, and where it works (工单 #283): Aide's own project, named, and what becomes of it. */}
      <More line={at ? undefined : t("dsh.install.short")} label={why ? t("dsh.install.why") : undefined}>
        {why && <p>{why}</p>}
        <p>{t("dsh.install.handOverNote")}</p>
        <p>{t("dsh.install.where")}</p>
      </More>
      {error && <span className="err" role="alert">{error}</span>}
      <details className="fold dsh-manual">
        <summary>{t("dsh.install.manual")}</summary>
        {!pkg ? (
          <button className="btn sm" onClick={prepare} disabled={busy}>{busy ? t("dsh.install.preparing") : t("dsh.install.prepare")}</button>
        ) : (
          <ol>
            {prepared && <li>{t("dsh.install.backedUp", { count: prepared.backedUp.length, dir: prepared.backupDir })}</li>}
            {prepared && !prepared.desktopProfile && <li className="warn">{t("dsh.install.noProfile")}</li>}
            <li>
              {t("dsh.install.step")}
              <span className="dsh-path">
                <span className="mono sel-text">{pkg}</span>
                <button className="btn sm" onClick={() => navigator.clipboard.writeText(pkg).then(() => setCopied(true))}>
                  {copied ? t("dsh.install.copied") : t("dsh.install.copy")}
                </button>
              </span>
            </li>
            <li>{t("dsh.install.restart")}</li>
          </ol>
        )}
      </details>
    </div>
  );
}
