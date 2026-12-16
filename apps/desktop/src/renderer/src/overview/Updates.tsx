import { useState } from "react";
import { useTranslation } from "react-i18next";
import { codingAgentTitle, pendingUpdates, type PendingUpdate } from "@aide/core";
import { local } from "../api";
import { Icon } from "../icons";
import { useStore } from "../store";

/** Its name, as the banner says it: the agent's, DSH's plugin, or Aide. */
function updateName(u: PendingUpdate, plugin: string): string {
  return u.kind === "agent" ? codingAgentTitle(u.agent) : u.kind === "dshPlugin" ? plugin : "Aide";
}

/** Runs one update on its machine; whether it was done, by what the machine answers. */
async function runUpdate(u: PendingUpdate): Promise<boolean> {
  const machineId = u.machine.machineId;
  try {
    if (u.kind === "agent") return (await local.updateMachineAgent({ machineId, name: u.agent })).succeeded;
    if (u.kind === "dshPlugin") return !!(await local.installDSHBridge({ machineId }));
    return !!(await local.updateMachine({ machineId, now: false }));
  } catch {
    return false;
  }
}

/**
 * What can be updated, at the top of the overview (所有者 2026-12-16, 样式 A, as the phone's 机器 page): a blue banner,
 * "有 N 项可以更新", what they are and where, and one button for all of them. Blue, not orange: orange is only for what
 * waits on the owner. The sidebar's overview item carries their count in blue.
 */
export function Updates() {
  const { t, i18n } = useTranslation("overview");
  const st = useStore();
  const [busy, setBusy] = useState(false);
  // How far 全部更新 is, and which didn't go, by name and machine (工单 #291 #38).
  const [through, setThrough] = useState({ n: 0, of: 0 });
  const [failed, setFailed] = useState<string[]>([]);
  const ups = st.status?.machineOnly ? [] : pendingUpdates(st.machines);
  if (ups.length === 0) return null;
  const plugin = t("updates.dshPlugin");
  const many = new Set(ups.map((u) => u.machine.machineId)).size > 1;
  const what = many
    ? ups.map((u) => t("updates.on", { name: updateName(u, plugin), machine: u.machine.machineName })).join(" · ")
    : [...ups.map((u) => updateName(u, plugin)), ups[0].machine.machineName].join(" · ");
  const all = async () => {
    setBusy(true);
    setFailed([]);
    const bad: string[] = [];
    setThrough({ n: 0, of: ups.length });
    // One at a time: each is its own request to its machine.
    for (const [i, u] of ups.entries()) {
      if (!(await runUpdate(u))) bad.push(t("updates.on", { name: updateName(u, plugin), machine: u.machine.machineName }));
      setThrough({ n: i + 1, of: ups.length });
    }
    // Its agents looked at again, so what is out now shows at once (Aide's own comes back on its own).
    const looked = new Map(ups.filter((u) => u.kind !== "aide").map((u) => [u.machine.machineId, u.machine]));
    for (const m of looked.values()) await local.checkAgents(m.local ? { onPurpose: true } : { machineId: m.machineId, onPurpose: true }).catch(() => {});
    setFailed(bad);
    setBusy(false);
  };
  return (
    <div className="ov-upd" role="region" aria-label={t("updates.title", { count: ups.length })}>
      <span className="ov-upd-ic"><Icon name="arrowDown" /></span>
      <div className="ov-upd-t">
        <b>{t("updates.title", { count: ups.length })}</b>
        {failed.length > 0 ? <span role="alert">{t("updates.failed", { count: failed.length, which: new Intl.ListFormat(i18n.language, { type: "conjunction" }).format(failed) })}</span> : <span>{what}</span>}
      </div>
      <button className="ov-upd-b" disabled={busy} onClick={() => void all()}>
        {busy ? (through.of > 1 ? t("updates.runningOf", { n: through.n, of: through.of }) : t("updates.running")) : ups.length === 1 ? t("updates.one") : t("updates.all")}
      </button>
    </div>
  );
}
