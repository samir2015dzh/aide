// What is being written to a conversation, kept while the owner looks elsewhere (工单 #291 #7): the words on this
// device (as the question panel keeps its answers), the files in memory only, each by its conversation's key
// ("session:<id>", "bot:<key>:<conversation>", "room:<id>"). Plain functions: node --test loads this file.

const prefix = "aide.composer.draft.v1:";

/** At most this many characters of a draft are kept on disk: a paste larger than that lasts as long as the window. */
export const DRAFT_KEEP_MAX = 64 * 1024;

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem"> & { readonly length?: number; key?: (i: number) => string | null };

function store(): Store | undefined {
  return typeof localStorage === "undefined" ? undefined : localStorage;
}

/** The words last written to this conversation, "" when none. */
export function readDraft(key: string): string {
  try {
    return store()?.getItem(prefix + key) ?? "";
  } catch {
    return "";
  }
}

/** Keeps the words written to this conversation; "" (sent, or cleared) forgets them. */
export function writeDraft(key: string, text: string) {
  try {
    const s = store();
    if (!s) return;
    if (text === "" || text.length > DRAFT_KEEP_MAX) s.removeItem(prefix + key);
    else s.setItem(prefix + key, text);
  } catch {
    // Without storage the draft lasts as long as the window (the files' way, below).
  }
}

/**
 * The machine's copy of a session's draft this device last wrote or took (工单 #296, @aide/core followDraft's base),
 * kept with the words on this device, under the same prefix: signing out forgets both.
 */
export function readDraftBase(key: string): { text: string; at: number } | undefined {
  try {
    const b = JSON.parse(store()?.getItem(prefix + "base:" + key) ?? "null") as { text?: unknown; at?: unknown } | null;
    return b && typeof b.text === "string" && typeof b.at === "number" ? { text: b.text, at: b.at } : undefined;
  } catch {
    return undefined;
  }
}

/** Keeps the copy this device agrees with; none forgets it. */
export function writeDraftBase(key: string, base: { text: string; at: number } | undefined) {
  try {
    if (base) store()?.setItem(prefix + "base:" + key, JSON.stringify(base));
    else store()?.removeItem(prefix + "base:" + key);
  } catch {
    // Without storage it is followed as one never followed before (its words its own).
  }
}

/**
 * The text a box shows once a send that began with `sent` went (工单 #291 #8): what was written since stays, the words
 * that went do not (工单 #297 #15); words changed within what went are the writer's, kept whole.
 */
export function afterSend(current: string, sent: string): string {
  return sent !== "" && current.startsWith(sent) ? current.slice(sent.length).replace(/^\s+/, "") : current;
}

/**
 * Once a send from the conversation `key` that took `sent` went (工单 #297 #7 #14 #15): the box, when it still shows
 * that conversation (`shown`), takes it as afterSend says (`show`); when it shows another by now, that conversation's
 * kept draft does and the box is left as it is.
 */
export function settleSent(key: string, sent: string, shown: string, show: (f: (cur: string) => string) => void) {
  if (key === shown) show((cur) => afterSend(cur, sent));
  else writeDraft(key, afterSend(readDraft(key), sent));
}

// The files about to go with a message, by conversation: kept in memory only (a file's bytes are not written to disk).
const files = new Map<string, unknown[]>();

export function readDraftFiles<T>(key: string): T[] {
  return (files.get(key) as T[] | undefined) ?? [];
}

export function writeDraftFiles<T>(key: string, list: T[]) {
  if (list.length === 0) files.delete(key);
  else files.set(key, list);
}

/** The files with these ids taken from the conversation `key`'s kept ones (a send from it went while it was not shown). */
export function dropDraftFiles<T extends { id: string }>(key: string, ids: readonly string[], revoke?: (file: T) => void) {
  const list = readDraftFiles<T>(key);
  if (revoke) list.filter((d) => ids.includes(d.id)).forEach(revoke);
  writeDraftFiles(key, list.filter((d) => !ids.includes(d.id)));
}

/** A deleted conversation's draft goes with it (工单 #297 #35): its words on this device and its files in memory. */
export function forgetDraft(key: string) {
  writeDraft(key, "");
  writeDraft(key.replace("session:", "side:"), ""); // what was being written beside it (SideChat)
  writeDraftBase(key, undefined);
  readDraftFiles<{ url?: string }>(key).forEach((d) => d.url && URL.revokeObjectURL(d.url));
  writeDraftFiles(key, []);
}

/** The sessions this device keeps words (or the machine's copy) for, by id. */
export function keptSessionDrafts(): string[] {
  const ids = new Set<string>();
  try {
    const s = store();
    if (!s || s.length === undefined || !s.key) return [];
    for (let i = 0; i < s.length; i++) {
      const k = s.key(i);
      for (const p of [prefix + "session:", prefix + "base:session:"]) if (k?.startsWith(p)) ids.add(k.slice(p.length));
    }
  } catch {
    // Nothing kept to read.
  }
  return [...ids].filter((id) => id !== "");
}

/** How many kept drafts one sweep asks about: one question each, to the session's machine. */
export const SWEEP_MAX = 100;

/**
 * The drafts of sessions deleted while this app was closed, or on another device, forgotten as the app starts (工单
 * #297 #35). Only a session its machine says is gone (gone(id) true) loses its draft: one on a machine out of reach,
 * or that could not be asked, keeps it, for the session may well be there. The ids forgotten.
 */
export async function sweepGoneDrafts(gone: (sessionId: string) => Promise<boolean>, forget: (sessionId: string) => void = (id) => forgetDraft(`session:${id}`)): Promise<string[]> {
  const out: string[] = [];
  for (const id of keptSessionDrafts().slice(0, SWEEP_MAX)) {
    let isGone = false;
    try {
      isGone = await gone(id);
    } catch {
      isGone = false;
    }
    if (isGone) {
      forget(id);
      out.push(id);
    }
  }
  return out;
}

/** Every draft forgotten (signing out, another account): they were the account's words. */
export function forgetDrafts(revoke?: (file: unknown) => void) {
  if (revoke) for (const list of files.values()) list.forEach(revoke);
  files.clear();
  try {
    const s = store();
    if (!s || s.length === undefined || !s.key) return;
    const keys: string[] = [];
    for (let i = 0; i < s.length; i++) {
      const k = s.key(i);
      if (k?.startsWith(prefix)) keys.push(k);
    }
    keys.forEach((k) => s.removeItem(k));
  } catch {
    // Nothing kept to remove.
  }
}
