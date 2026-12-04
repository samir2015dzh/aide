package io.aide.android

import io.aide.android.model.Item
import io.aide.android.model.Tool
import io.aide.android.ui.DRAFT_KEY
import io.aide.android.ui.EndFollow
import io.aide.android.ui.messageKeys
import io.aide.android.ui.toEndDescription
import io.aide.android.ui.toEndLabel
import io.aide.android.ui.unreadBadge
import io.aide.android.ui.unreadLabel
import java.util.Locale
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 工单 #241: the conversation's "back to the end" button. Following the end while the owner is there; once they scroll
 * up, nothing pulls the view down and the messages that come in are counted, until the end is in view again.
 */
class FollowEndTest {
    private val before = Locale.getDefault()

    @After fun locale() = Locale.setDefault(before)

    @Test fun atTheEndItFollowsAndCountsNothing() {
        val f = EndFollow()
        f.content(listOf("e1", "e2"))
        f.scrolled(byOwner = false, atEnd = false) // a message came in below: not the owner leaving
        f.content(listOf("e1", "e2", "e3"))
        assertTrue(f.following)
        assertEquals(0, f.unread)
    }

    @Test fun leavingTheEndStartsCounting() {
        val f = EndFollow()
        f.content(listOf("e1", "e2"))
        f.scrolled(byOwner = true, atEnd = false)
        assertFalse(f.following)
        assertEquals(0, f.unread)
        f.content(listOf("e1", "e2", "e3"))
        f.content(listOf("e1", "e2", "e3", "e4"))
        assertFalse(f.following)
        assertEquals(2, f.unread)
    }

    // 所有者裁定 2026-12-04: the owner sending a message while up there goes back to the end with it; their own message
    // is not a new one to them.
    @Test fun theOwnersOwnMessageTakesThemBackDown() {
        val f = EndFollow()
        f.content(listOf("e1", "e2"))
        f.scrolled(byOwner = true, atEnd = false)
        f.content(listOf("e1", "e2", "e3"))
        assertEquals(1, f.unread)
        f.toEnd() // the page, on sending
        f.content(listOf("e1", "e2", "e3", "mine"))
        assertTrue(f.following)
        assertEquals(0, f.unread)
    }

    @Test fun theOwnerScrollingNearTheEndStaysFollowing() {
        val f = EndFollow()
        f.content(listOf("e1"))
        f.scrolled(byOwner = true, atEnd = true)
        assertTrue(f.following)
    }

    @Test fun aReplyGrowingAsItStreamsCountsOnce() {
        val f = EndFollow()
        f.content(listOf("e1"))
        f.scrolled(byOwner = true, atEnd = false)
        f.content(listOf("e1", DRAFT_KEY)) // starts
        f.content(listOf("e1", DRAFT_KEY)) // grows
        assertEquals(1, f.unread)
        f.content(listOf("e1", "e5")) // stored: the same reply
        assertEquals(1, f.unread)
        f.content(listOf("e1", "e5", DRAFT_KEY)) // the next one
        assertEquals(2, f.unread)
    }

    @Test fun aReplyAlreadyStreamingWhenTheOwnerLeftIsNotNewOnceStored() {
        val f = EndFollow()
        f.content(listOf("e1", DRAFT_KEY))
        f.scrolled(byOwner = true, atEnd = false)
        f.content(listOf("e1", "e5"))
        assertEquals(0, f.unread)
        f.content(listOf("e1", "e5", "e7"))
        assertEquals(1, f.unread)
    }

    @Test fun toolStepsAreNotMessages() {
        val tools = Item.Tools("e3", listOf(Tool("c1", "read", "a.go")))
        val items = listOf(
            Item.User("e1", "hi", from = "owner"),
            Item.Agent("e2", "looking"),
            tools,
            Item.TurnEnd("e4", failed = true, text = "x"),
            Item.Message("e6", "other", "note", sent = false),
            Item.Draft(DRAFT_KEY, "writing"),
        )
        assertEquals(listOf("e1", "e2", "e6", DRAFT_KEY), messageKeys(items))
        val f = EndFollow()
        f.content(messageKeys(items.take(2)))
        f.scrolled(byOwner = true, atEnd = false)
        f.content(messageKeys(items.take(4))) // tool calls and a turn's end come in
        assertEquals(0, f.unread)
        // A tool step growing (its result) is not a message either.
        f.content(messageKeys(items.take(2) + tools.copy(calls = tools.calls.map { it.copy(result = "ok") })))
        assertEquals(0, f.unread)
    }

    @Test fun backAtTheEndClears() {
        val f = EndFollow()
        f.content(listOf("e1"))
        f.scrolled(byOwner = true, atEnd = false)
        f.content(listOf("e1", "e2", "e3"))
        assertEquals(2, f.unread)
        f.scrolled(byOwner = true, atEnd = true) // scrolled down by hand
        assertTrue(f.following)
        assertEquals(0, f.unread)
        f.content(listOf("e1", "e2", "e3", "e4"))
        assertEquals(0, f.unread)
        f.scrolled(byOwner = true, atEnd = false)
        f.content(listOf("e1", "e2", "e3", "e4", "e5"))
        assertEquals(1, f.unread)
        f.toEnd() // the button
        assertTrue(f.following)
        assertEquals(0, f.unread)
    }

    @Test fun earlierMessagesReadInAboveAreNotNew() {
        val f = EndFollow()
        f.content(listOf("e10", "e11"))
        f.scrolled(byOwner = true, atEnd = false)
        f.content(listOf("e1", "e2", "e10", "e11"))
        assertEquals(0, f.unread)
        f.content(listOf("e1", "e2", "e10", "e11", "e12"))
        assertEquals(1, f.unread)
    }

    @Test fun aPageOpenedElsewhereCountsFromWhatItFirstHolds() {
        val f = EndFollow(following = false)
        f.content(emptyList()) // still reading
        f.content(listOf("m-1", "m-2"))
        assertFalse(f.following)
        assertEquals(0, f.unread)
        f.content(listOf("m-1", "m-2", "m-3"))
        assertEquals(1, f.unread)
        f.scrolled(byOwner = false, atEnd = true) // its end in view: following from there
        assertTrue(f.following)
        assertEquals(0, f.unread)
    }

    @Test fun theCountStopsAt99Plus() {
        val f = EndFollow()
        f.content(listOf("e0"))
        f.scrolled(byOwner = true, atEnd = false)
        f.content(listOf("e0") + (1..150).map { "e$it" })
        assertEquals(150, f.unread)
        assertEquals("99+", unreadBadge(f.unread))
        assertEquals("99", unreadBadge(99))
        assertEquals("3", unreadBadge(3))
    }

    @Test fun labels() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        assertEquals("回到底部", toEndLabel(false))
        assertEquals("正在输出 · 回到底部", toEndLabel(true))
        assertEquals("", unreadLabel(0))
        assertEquals("3 条新消息", unreadLabel(3))
        assertEquals("99+ 条新消息", unreadLabel(120))
        assertEquals("回到底部", toEndDescription(false, 0))
        assertEquals("正在输出 · 回到底部，3 条新消息", toEndDescription(true, 3))
        Locale.setDefault(Locale.US)
        assertEquals("Jump to latest", toEndLabel(false))
        assertEquals("3 new", unreadLabel(3))
        assertEquals("Jump to latest, 3 new messages", toEndDescription(false, 3))
    }
}
