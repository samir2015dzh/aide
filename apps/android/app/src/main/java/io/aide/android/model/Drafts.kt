package io.aide.android.model

import io.aide.android.api.SessionDraft

// A session's draft, followed across the owner's devices (工单 #296): the Kotlin copy of packages/core drafts.ts. The
// words being written to a session's box are kept on its machine too, written a moment after the typing stops; a
// device takes a later copy only while its box holds the copy it last wrote or took (its base), i.e. it has nothing of
// its own unwritten. Words typed here and not written yet are never replaced: written next, they are the last write.

/** A copy of a draft as the machine kept it: at, its updated_at in ms (0: none). */
data class DraftCopy(val text: String, val at: Long)

/** How long after the last key the words are written to the machine. */
const val DRAFT_SYNC_DELAY_MS = 800L

/** The most the machine keeps of a draft, in bytes (UTF-8); a longer one stays on this device alone. */
const val DRAFT_SYNC_MAX_BYTES = 64 * 1024

/** What a device does with the machine's copy: show, the words to put in the box (null: leave it); base, what it agrees with from now on (null: as it was). */
data class DraftFollow(val show: String? = null, val base: DraftCopy? = null)

fun followDraft(local: String, base: DraftCopy?, remote: DraftCopy?): DraftFollow {
    if (remote == null || (base != null && remote.at <= base.at)) return DraftFollow()
    if (local == remote.text) return DraftFollow(base = remote)
    val unwritten = local != (base?.text ?: "")
    return if (unwritten) DraftFollow() else DraftFollow(show = remote.text, base = remote)
}

/** Whether the box's words are to be written to the machine: changed since the base, and not too long to keep there. */
fun draftToWrite(local: String, base: DraftCopy?): Boolean =
    local != (base?.text ?: "") && local.toByteArray(Charsets.UTF_8).size <= DRAFT_SYNC_MAX_BYTES

/** The machine's copy as a session carries it (Session.draft), null when it keeps none. */
fun draftCopy(d: SessionDraft?): DraftCopy? =
    d?.let { DraftCopy(it.text, if (it.updatedAt.isEmpty()) 0L else runCatching { java.time.Instant.parse(it.updatedAt).toEpochMilli() }.getOrDefault(0L)) }
