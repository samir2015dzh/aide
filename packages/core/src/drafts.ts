// A session's draft, followed across the owner's devices (工单 #296, after Happy 2.0): the words being written to a
// session's box are kept on its machine too (SetSessionDraft, Session.draft), so another device goes on with them.
// Text only; the files stay on the device they were added on. A device writes its words a moment after the typing
// stops (DRAFT_SYNC_DELAY_MS), never with every key.
//
// Who wins: the last write the machine kept (its updated_at, later for each write). A device remembers the machine's
// copy it last wrote or took (its base); it takes a later copy only while what its box holds is that base, i.e. it
// has nothing of its own unwritten. Words typed here and not yet written are never replaced: they are written next,
// and so are the last write. A device that never followed this session (no base) counts all it holds as its own.

/** A copy of a draft as the machine kept it: at, its updated_at in ms (0: none). */
export type DraftCopy = { text: string; at: number };

/** How long after the last key the words are written to the machine. */
export const DRAFT_SYNC_DELAY_MS = 800;

/** The most the machine keeps of a draft, in bytes (UTF-8); a longer one stays on this device alone. */
export const DRAFT_SYNC_MAX_BYTES = 64 * 1024;

/**
 * What a device does with the machine's copy (remote) while its box holds `local` and it last agreed with `base`:
 * show, the words to put in the box (none: leave it); base, what it agrees with from now on (none: as it was).
 */
export function followDraft(local: string, base: DraftCopy | undefined, remote: DraftCopy | undefined): { show?: string; base?: DraftCopy } {
  if (!remote || (base && remote.at <= base.at)) return {};
  if (local === remote.text) return { base: remote };
  const unwritten = local !== (base?.text ?? "");
  return unwritten ? {} : { show: remote.text, base: remote };
}

/** Whether the box's words are to be written to the machine: changed since the base, and not too long to keep there. */
export function draftToWrite(local: string, base: DraftCopy | undefined): boolean {
  return local !== (base?.text ?? "") && new TextEncoder().encode(local).length <= DRAFT_SYNC_MAX_BYTES;
}

/** The machine's copy as a session carries it (Session.draft), undefined when it keeps none. */
export function draftCopy(d: { text: string; updatedAt?: { seconds: bigint; nanos: number } } | undefined): DraftCopy | undefined {
  if (!d) return undefined;
  const at = d.updatedAt ? Number(d.updatedAt.seconds) * 1000 + Math.floor(d.updatedAt.nanos / 1e6) : 0;
  return { text: d.text, at };
}
