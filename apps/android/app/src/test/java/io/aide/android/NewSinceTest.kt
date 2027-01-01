package io.aide.android

import io.aide.android.api.AgentMessage
import io.aide.android.api.SessionEvent
import io.aide.android.api.TurnCompleted
import io.aide.android.api.UserMessage
import io.aide.android.model.NewPart
import io.aide.android.model.Transcript
import io.aide.android.model.newSince
import org.junit.Assert.assertEquals
import org.junit.Test
import java.time.Instant

/** Where 「从这里开始是新的」 stands (model/NewSince.kt). */
class NewSinceTest {
    private val start = Instant.parse("2026-12-30T08:00:00Z")
    private val events = mutableListOf<SessionEvent>()
    /** Each event a minute after the one before. */
    private fun add(e: SessionEvent) { events += e.copy(seq = events.size + 1L, ts = start.plusSeconds(60L * events.size).toString()) }
    private fun says(text: String) = add(SessionEvent(agentMessage = AgentMessage(text)))
    private fun asks(text: String, from: String = "owner") = add(SessionEvent(userMessage = UserMessage(text, from = from)))
    private fun ends(turn: Int) = add(SessionEvent(turnCompleted = TurnCompleted(turn = turn)))

    /** minutes: when the page opens, after the first event. */
    private fun new(read: Long = 0, seen: Int = 0, minutes: Long = 1_000, held: List<SessionEvent> = events, whole: Boolean = true): NewPart {
        val rows = Transcript().also { t -> held.forEach(t::add) }.stored()
        return newSince(held, whole, rows, read, seen, start.plusSeconds(60 * minutes))
    }

    init {
        asks("一"); says("答一"); ends(1) // 1-3
        asks("二", from = "c_muse"); says("答二"); ends(2) // 4-6
    }

    @Test fun theFirstSinceItWasRead() {
        assertEquals("e4", new(read = 3).key)
        assertEquals("e5", new(read = 4).key)
        assertEquals(NewPart(), new(read = 6))
    }

    @Test fun howMuchItIs() {
        assertEquals(NewPart("e4", rows = 2), new(read = 3))
        assertEquals(1, new(read = 4).rows)
    }

    @Test fun whatWasSeenOnAnotherDeviceIsNotNew() {
        assertEquals("e4", new(seen = 1).key)
        assertEquals("e4", new(read = 2, seen = 1).key)
        assertEquals(NewPart(), new(read = 2, seen = 2))
    }

    @Test fun neverOpenedNothingIs() = assertEquals(NewPart(), new())

    @Test fun norIsTheOwnersOwnMessageOrWhatIsBeforeIt() {
        asks("三") // 7
        assertEquals(NewPart(), new(read = 3))
        says("答三") // 8
        assertEquals("e8", new(read = 3).key)
    }

    @Test fun norWhatComesWhileItIsLookedAt() {
        // Opened in the sixth minute, once the turn ended; what comes after is not new, nor moves the line.
        asks("三"); says("答三")
        assertEquals(NewPart(), new(read = 6, minutes = 5))
        assertEquals("e4", new(read = 3, minutes = 5).key)
    }

    @Test fun whatIsNotHeldYetIsReadFirst() {
        assertEquals(NewPart(readBack = true), new(read = 2, held = events.drop(4), whole = false))
        assertEquals(NewPart(readBack = true), new(seen = 1, held = events.drop(4), whole = false))
        assertEquals("e5", new(read = 4, held = events.drop(4), whole = false).key)
        // Seen up to a turn the conversation does not hold at all.
        assertEquals(NewPart(), new(seen = 9, held = events.drop(3)))
    }
}
