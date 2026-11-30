// Antigravity Remote Control (工单 #186): Google's own way to go on with the Antigravity app's conversations from a
// browser (https://antigravity.google/docs/remote-control.md). Aide reads the app's conversations only (#184); from one,
// it opens Remote Control. A link straight into a conversation names the machine's Remote Control instance, which the
// app keeps to itself: the owner pastes the address Remote Control shows for the machine once, and it is remembered for
// that machine (on this computer). Aide sends nothing through Remote Control itself.

/** Remote Control's dashboard, where the owner picks the machine. */
export const rcHome = "https://antigravity.google.com";

const instanceRE = /^[A-Za-z0-9_-]{4,128}$/;

/**
 * The Remote Control instance an address names (`https://antigravity.google.com/r/<instance>…`), or the instance
 * itself pasted alone; undefined for anything else.
 */
export function instanceFrom(pasted: string): string | undefined {
  const s = pasted.trim();
  if (instanceRE.test(s)) return s;
  let u: URL;
  try {
    u = new URL(s);
  } catch {
    return undefined;
  }
  if (u.protocol !== "https:" || u.hostname !== "antigravity.google.com") return undefined;
  const m = /^\/r\/([^/?#]+)/.exec(u.pathname);
  const id = m ? decodeURIComponent(m[1]) : "";
  return instanceRE.test(id) ? id : undefined;
}

/** Straight into a conversation of the app on that instance. */
export function rcLink(instance: string, conversationId: string): string {
  return `${rcHome}/r/${encodeURIComponent(instance)}?p=${encodeURIComponent(`c/${conversationId}`)}`;
}

const key = (machineId: string) => `agy-rc:${machineId}`;

/** The instance remembered for a machine, if any (a convenience on this computer: it may be gone). */
export function savedInstance(machineId: string): string | undefined {
  try {
    const v = localStorage.getItem(key(machineId)) ?? "";
    return instanceRE.test(v) ? v : undefined;
  } catch {
    return undefined;
  }
}

export function saveInstance(machineId: string, instance: string | undefined): void {
  try {
    if (instance) localStorage.setItem(key(machineId), instance);
    else localStorage.removeItem(key(machineId));
  } catch {
    // Not remembered: the owner can paste it again.
  }
}
