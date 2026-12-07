package io.aide.android.model

import io.aide.android.api.AgentMessage
import io.aide.android.api.ReadClaudeSessionResponse
import io.aide.android.api.SessionEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** 工单 #251: what the Claude app's session page holds, read on from its last event: in order, each event once. */
class ClaudeReadTest {
    private fun ev(seq: Long, text: String = "#$seq") = SessionEvent(seq = seq, agentMessage = AgentMessage(text))
    private fun seqs(r: ClaudeRead) = r.events.map { it.seq }

    @Test fun lastPageThenEarlierAboveInOrderOnce() {
        val r = ClaudeRead()
        assertEquals(0L, r.last)
        r.page(ReadClaudeSessionResponse(events = listOf(ev(5000), ev(3000), ev(4000), ev(4000)), hasMoreBefore = true), 0)
        assertEquals(listOf(3000L, 4000L, 5000L), seqs(r))
        assertTrue(r.read && r.more)
        // An earlier page that overlaps what it holds: only what is before it goes above.
        r.page(ReadClaudeSessionResponse(events = listOf(ev(1000), ev(2000), ev(3000))), 3000)
        assertEquals(listOf(1000L, 2000L, 3000L, 4000L, 5000L), seqs(r))
        assertFalse(r.more)
    }

    @Test fun readOnAppendsWhatCameAfterOnly() {
        val r = ClaudeRead()
        r.page(ReadClaudeSessionResponse(events = listOf(ev(1000), ev(2000))), 0)
        assertEquals(2000L, r.cursor(anchored = false))
        assertTrue(r.readOn(ReadClaudeSessionResponse(hasMoreBefore = true), anchored = false))
        assertEquals(listOf(1000L, 2000L), seqs(r))
        // Out of order and twice in the answer: once each, in order.
        assertTrue(r.readOn(ReadClaudeSessionResponse(events = listOf(ev(3001), ev(3000), ev(3001)), hasMoreBefore = true), anchored = false))
        assertEquals(listOf(1000L, 2000L, 3000L, 3001L), seqs(r))
    }

    @Test fun whatCantFollowOnIsReadWholeAgain() {
        fun kept() = ClaudeRead().apply { page(ReadClaudeSessionResponse(events = listOf(ev(1000), ev(2000), ev(3000))), 0) }
        // More than a page came.
        assertFalse(kept().readOn(ReadClaudeSessionResponse(events = listOf(ev(4000)), hasMoreBefore = true, hasMoreAfter = true), anchored = false))
        // The seq went back / the machine answered it whole.
        assertFalse(kept().readOn(ReadClaudeSessionResponse(events = listOf(ev(1000), ev(2000), ev(3000), ev(4000))), anchored = false))
        assertFalse(kept().readOn(ReadClaudeSessionResponse(events = listOf(ev(2500), ev(4000)), hasMoreBefore = true), anchored = false))
        // Nothing at or before the cursor any more: emptied or replaced.
        assertFalse(kept().readOn(ReadClaudeSessionResponse(), anchored = false))
        assertFalse(kept().readOn(ReadClaudeSessionResponse(events = listOf(ev(9000))), anchored = false))
        // What could not follow on is left as it was, for the whole read to replace.
        val r = kept()
        r.readOn(ReadClaudeSessionResponse(events = listOf(ev(1000), ev(4000))), anchored = false)
        assertEquals(listOf(1000L, 2000L, 3000L), seqs(r))
    }

    @Test fun openedAgainFromItsLastEventStillThere() {
        val r = ClaudeRead().apply { page(ReadClaudeSessionResponse(events = listOf(ev(1000), ev(2000), ev(3000))), 0) }
        assertEquals(2999L, r.cursor(anchored = true))
        // The last event as shown, then what came: what came is appended.
        assertTrue(r.readOn(ReadClaudeSessionResponse(events = listOf(ev(3000), ev(4000)), hasMoreBefore = true), anchored = true))
        assertEquals(listOf(1000L, 2000L, 3000L, 4000L), seqs(r))
        // Cut since (the last event is gone), or rewritten in place (it is not as shown): read whole again.
        assertFalse(r.readOn(ReadClaudeSessionResponse(hasMoreBefore = true), anchored = true))
        assertFalse(r.readOn(ReadClaudeSessionResponse(events = listOf(ev(4000, "其他内容")), hasMoreBefore = true), anchored = true))
        assertEquals(listOf(1000L, 2000L, 3000L, 4000L), seqs(r))
    }
}
