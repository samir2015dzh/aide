package io.aide.android.model

import io.aide.android.api.SessionEvent
import java.time.Instant

/** What of a conversation is new: its first row's key (null: nothing) and how many rows, or that what is held does not reach back to it yet. */
data class NewPart(val key: String? = null, val rows: Int = 0, val readBack: Boolean = false)

/**
 * 「从这里开始是新的」: the first of rows that came since the owner last read the session and before this visit of it.
 * read: the last event this phone had shown when its page was last in front, 0 when it never was; seenTurns: the turns
 * the owner saw on any device (Session.seen, as it was before this visit told of itself), 0 for none. What the owner
 * wrote was there when they wrote it: nothing up to it is new. Nothing is for a session never opened.
 */
fun newSince(events: List<SessionEvent>, whole: Boolean, rows: List<Item>, read: Long, seenTurns: Int, visit: Instant): NewPart {
    if (events.isEmpty() || (read == 0L && seenTurns == 0)) return NewPart()
    val before = events.filter { instant(it.ts) <= visit }
    val upTo = maxOf(
        read,
        before.lastOrNull { seenTurns > 0 && it.turnCompleted?.turn == seenTurns }?.seq ?: 0L,
        before.lastOrNull { it.userMessage != null && it.userMessage.from in OWNER }?.seq ?: 0L,
    )
    if (!whole && events.first().seq > upTo + 1) return NewPart(readBack = true)
    if (upTo == 0L) return NewPart() // the turn seen is not in the conversation any more
    val last = before.lastOrNull()?.seq ?: 0L
    val new = rows.filter { it !is Item.TurnSum && (it.key.removePrefix("e").toLongOrNull() ?: 0L) in (upTo + 1)..last }
    return NewPart(new.firstOrNull()?.key, new.size)
}

/** Who a message of the owner's is from ("" from a machine that does not say). */
private val OWNER = setOf("owner", "")
