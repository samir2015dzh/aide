import type { Machine } from "@aide/proto/local";
import type { UpdateMachineResponse } from "@aide/proto/machine";

/**
 * Updating Aide on a machine from this device (工单 #250, MachineAdminService.UpdateMachine), as its page says it:
 * from the machine's status (SelfUpdate) and what this device last asked of it. Once an update asked for is under
 * way, the machine restarts and is offline a moment; its version read back says it is done.
 */
export type MachineUpdateView =
  /** Its status says nothing of it: an Aide from before, updated by hand there once. */
  | { kind: "older" }
  /** The Aide app's own aided, which the app updates; one not run as its service, updated by hand there. */
  | { kind: "app" }
  | { kind: "manual" }
  | { kind: "offline" }
  /** Asked, the new version installed: back once it runs it. */
  | { kind: "updating"; version: string }
  | { kind: "updated"; version: string }
  /** It waits for the sessions there to end. */
  | { kind: "waiting"; version: string }
  | { kind: "failed"; error: string }
  | { kind: "current"; version: string }
  | { kind: "available"; version: string }
  /** It can be updated; nothing is known of a newer one yet. */
  | { kind: "idle" };

export function machineUpdateView(m: Pick<Machine, "online" | "status">, asked?: UpdateMachineResponse): MachineUpdateView {
  const su = m.status?.selfUpdate;
  const version = m.status?.version ?? "";
  if (asked?.outcome === "updating") return version === asked.latest ? { kind: "updated", version } : { kind: "updating", version: asked.latest };
  if (!su) return m.online ? { kind: "older" } : { kind: "offline" };
  if (su.unsupported === "app") return { kind: "app" };
  if (su.unsupported) return { kind: "manual" };
  if (!m.online) return { kind: "offline" };
  if (su.waiting) return { kind: "waiting", version: su.waiting };
  if (su.error) return { kind: "failed", error: su.error };
  if (asked?.outcome === "current" && !su.available) return { kind: "current", version };
  if (su.available) return { kind: "available", version: su.available };
  return { kind: "idle" };
}
