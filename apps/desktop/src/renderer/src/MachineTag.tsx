import { useTranslation } from "react-i18next";
import { useStore } from "./store";
import { machineTag, manyMachines } from "./machineScope";

/**
 * A session's machine where its title is (the owner's rule, 2026-11-21): with more than one machine, which
 * one it is on, this one tinted and said as such in its tooltip; with one, nothing (there is nothing to tell apart).
 */
export function MachineTag({ machineId }: { machineId: string }) {
  const { t } = useTranslation("common");
  const st = useStore();
  if (!manyMachines(st.machines)) return null;
  const m = machineTag(st.machines, machineId);
  return (
    <span className={`mtag ${m.local ? "here" : ""}`} title={t("machineTag.on", { name: m.local ? t("machineTag.here", { name: m.name }) : m.name })}>
      {m.name}
    </span>
  );
}

/** The machine what is written goes to, when it is another one: the message box says it in its placeholder. */
export function useElsewhere(machineId: string): string | undefined {
  const st = useStore();
  const m = manyMachines(st.machines) ? machineTag(st.machines, machineId) : undefined;
  return m && !m.local ? m.name : undefined;
}

/** Where what is written goes, as a session is about to be taken over, while there are several machines. */
export function WritesTo({ machineId }: { machineId: string }) {
  const { t } = useTranslation("common");
  const st = useStore();
  if (!manyMachines(st.machines)) return null;
  const m = machineTag(st.machines, machineId);
  return (
    <p className="mto" role="note">
      {t("machineTag.to", { name: m.local ? t("machineTag.here", { name: m.name }) : m.name })}
    </p>
  );
}
