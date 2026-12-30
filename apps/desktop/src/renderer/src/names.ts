import type { Session } from "@aide/proto/session";
import { codingAgentShort } from "@aide/core";
import { i18n } from "../../shared/i18n";
import type { Store } from "./store";

// What the owner's grants and machines are called where work is said.

export function grantLabel(st: Store, s: Session): string {
  if (s.createdBy === "owner") return i18n.t("common:sidebar.you");
  return st.clients.find((c) => c.clientId === s.createdBy)?.label ?? i18n.t("common:sidebar.disconnectedGrant");
}

/** Who sent work, in a row: the owner as "You", the others as their grants name them. */
export function senderName(st: Store, clientId: string): string {
  if (clientId === "owner") return i18n.t("common:sidebar.you");
  return st.clients.find((c) => c.clientId === clientId)?.label ?? i18n.t("common:sidebar.disconnectedGrant");
}

/** A session's second line in lists: who sent the work to which coding agent, and the project. */
export function senderLine(st: Store, s: Session): string {
  return `${senderName(st, s.createdBy)} → ${codingAgentShort(s.agent)} · ${s.projectId}`;
}

export function machineName(st: Store, id: string): string {
  return st.machines.find((m) => m.machineId === id)?.machineName ?? id;
}
