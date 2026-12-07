package io.aide.android.model

import io.aide.android.api.ReadClaudeSessionResponse
import io.aide.android.api.SessionEvent

/**
 * What the page of one of the Claude desktop app's sessions holds of its conversation (工单 #251, as the desktop
 * follows one since #246): the last page when first opened, earlier pages on request, then only what Claude Code
 * wrote after the last event it shows. Kept while the app runs, so that opening it again reads what came since only.
 */
class ClaudeRead {
    /** Oldest first, each seq once. */
    var events: List<SessionEvent> = emptyList()
        private set
    var more = false
        private set
    /** Read at least once: what it holds can be shown at once and read on from. */
    var read = false
        private set

    /** The cursor to read on from: the last event it shows (0: none, read its last page). */
    val last: Long get() = events.lastOrNull()?.seq ?: 0

    /** A page read before [before] (0: its last page, which replaces what it held; else above what it holds). */
    fun page(r: ReadClaudeSessionResponse, before: Long) {
        val got = r.events.sortedBy { it.seq }.distinctBy { it.seq }
        events = if (before > 0) got.filter { it.seq < (events.firstOrNull()?.seq ?: Long.MAX_VALUE) } + events else got
        more = r.hasMoreBefore
        read = true
    }

    /** Where to read on from: after [last]; [anchored], from the last event itself, to see it is still what it shows. */
    fun cursor(anchored: Boolean): Long = if (anchored) (last - 1).coerceAtLeast(0) else last

    /**
     * What was read from [cursor]: appended, true. False when it can't be followed on and its last page is to be read
     * again, whole: more came than a page; the machine answered from before the cursor (its seq went back, or it read
     * it whole); it has nothing at or before the cursor any more (read after a seq, has_more_before says whether any
     * event is there: the transcript was emptied or replaced); or, [anchored], the last event it shows is not there
     * as shown (the transcript was cut or rewritten since).
     */
    fun readOn(r: ReadClaudeSessionResponse, anchored: Boolean): Boolean {
        val after = last
        var got = r.events.sortedBy { it.seq }.distinctBy { it.seq }
        if (anchored) {
            if (got.firstOrNull() != events.lastOrNull()) return false
            got = got.drop(1)
        } else if (after > 0 && !r.hasMoreBefore) return false
        if (r.hasMoreAfter || got.any { it.seq <= after }) return false
        if (got.isNotEmpty()) events = events + got
        return true
    }
}
