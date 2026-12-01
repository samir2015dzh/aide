package io.aide.android

import io.aide.android.api.WakeProblem
import io.aide.android.model.looksInternal
import io.aide.android.model.wakeProblemText
import io.aide.android.model.wakeReason
import io.aide.android.ui.deliveryWords
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** 工单 #235: what the machine, the core and the relay say in their own words (English, ids) never reaches the screen. */
class RawTextTest {
    @Before fun zh() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    @Test fun deliveryReasonFromAnOlderMachine() {
        val (raw, bad) = deliveryWords("ROOM_DELIVERY_STATE_FAILED", "Hermes", "c_wmexon2lzsr2bmydpo3n4uka has no inbox yet", false)
        assertTrue(bad)
        assertFalse(raw, raw.contains("c_") || raw.contains("inbox"))
        assertTrue(raw, raw.startsWith("没送到 Hermes"))
        val words = "没送到 Hermes：它那边的 Aide 还收不了消息（多半要更新）。更新后可以重发。"
        assertEquals(words, deliveryWords("ROOM_DELIVERY_STATE_FAILED", "Hermes", words, false).first)
    }

    @Test fun coreErrorsNotForPeople() {
        assertTrue(looksInternal("c_wmexon2lzsr2bmydpo3n4uka has no inbox yet"))
        assertTrue(looksInternal("sending: dial tcp 10.0.0.1:443: i/o timeout"))
        assertFalse(looksInternal("session s_1 has a turn in progress (running)"))
    }

    @Test fun relayWordsForDoorbells() {
        val r = wakeReason(302, "the webhook answered 302")
        assertFalse(r, r.contains("webhook answered"))
        assertTrue(r, r.contains("302"))
        assertFalse(wakeReason(0, "", step = "quic", target = "x.example").contains("quic"))
        assertEquals("请检查 webhook 地址", wakeProblemText(WakeProblem(field = "url", code = "too_long", message = "the URL is too long")))
    }
}
