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
 * The text a box shows once a send that began with `sent` went (工单 #291 #8): cleared only when nothing was written
 * meanwhile, else what was written since stays.
 */
export function afterSend(current: string, sent: string): string {
  return current === sent ? "" : current;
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
