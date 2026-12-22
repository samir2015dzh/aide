package io.aide.android.model

import io.aide.android.api.SessionEvent

/**
 * What is held of a conversation (工单 #308): events that follow one another; whole: from its first one. A long one is
 * read by segments, the last first and the earlier ones as the owner scrolls up, by the rule the desktop has
 * (session/segments.ts).
 */
data class EventSegment(val events: List<SessionEvent> = emptyList(), val whole: Boolean = false) {
    val first: Long get() = events.firstOrNull()?.seq ?: 0
    val last: Long get() = events.lastOrNull()?.seq ?: 0

    /** The last segment read, with what was held: one after the other when nothing is missing between, else the segment alone. */
    fun withTail(page: List<SessionEvent>, moreBefore: Boolean): EventSegment = when {
        page.isEmpty() -> copy(whole = whole || events.isEmpty())
        last == 0L || page.first().seq > last + 1 -> EventSegment(page, !moreBefore)
        else -> EventSegment(events + page.filter { it.seq > last }, whole || !moreBefore)
    }

    /** An earlier page before what is held, each event once. */
    fun withEarlier(page: List<SessionEvent>, moreBefore: Boolean): EventSegment =
        EventSegment(if (events.isEmpty()) page else page.filter { it.seq < first } + events, !moreBefore || page.isEmpty())

    /** The held events after the last gap between them: a copy kept by a version that read from the start could have one. */
    fun unbroken(): EventSegment {
        for (i in events.lastIndex downTo 1) if (events[i].seq > events[i - 1].seq + 1) return EventSegment(events.subList(i, events.size).toList(), false)
        return this
    }

    /**
     * The seq the conversation shows from: 0, all of it, when it is whole; else its first turn or message, never inside
     * a run of tools, which is one row and would change as the rest of it comes in above.
     */
    fun shownFrom(): Long = if (whole) 0 else (events.firstOrNull { it.startsRow() } ?: events.firstOrNull())?.seq ?: 0

    /**
     * Whether more is read by itself after the first segment, up to MOST: back to the start of the turn the conversation
     * ends in, which what its page works out of that turn needs (its checklist, its whole reply to copy).
     */
    fun readsOn(): Boolean = !whole && events.size in 1 until MOST && events.none { it.turnStarted != null }

    companion object {
        /** How many events are read at a time: a few screens of a conversation, some tens of KB from another machine. */
        const val SIZE = 200
        /** How many are read at a time when they are needed at once (to a search hit, across one long run of tools): the most a machine gives. */
        const val MOST = 1000

        private fun SessionEvent.startsRow() = turnStarted != null || userMessage != null || agentMessage?.text?.isNotBlank() == true

        /**
         * Whether opening a conversation reads its last segment apart, then follows it; else it is followed from the last
         * event held (0: from its start), which reads no more than a segment. known: its last event as the list knows it
         * (0: not known).
         */
        fun readsTail(heldLast: Long, known: Long): Boolean =
            if (heldLast == 0L) known == 0L || known > SIZE else known > heldLast + SIZE
    }
}
