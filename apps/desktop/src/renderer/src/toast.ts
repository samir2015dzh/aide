/** How a toast looks: a done action's check, or a failed one's warning (工单 UI 普查: a failure never shows a check). */
export function toastLook(tone: "error" | undefined): { icon: "check" | "warn"; cls: string; role: "status" | "alert" } {
  return tone === "error" ? { icon: "warn", cls: "fail", role: "alert" } : { icon: "check", cls: "", role: "status" };
}

/**
 * How long a toast stays, unless the pointer or focus is on it (工单 #291 #34): a done action's 5.2 s, one with a
 * button (an undo) longer to reach it, a failure longer still to read it; each can be closed sooner.
 */
export function toastLife(tone: "error" | undefined, button: boolean): number {
  return tone === "error" ? 12_000 : button ? 8_000 : 5_200;
}
