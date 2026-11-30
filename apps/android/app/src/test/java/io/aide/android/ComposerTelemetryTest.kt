package io.aide.android

import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionUsage
import io.aide.android.api.TurnCompleted
import io.aide.android.api.TurnStarted
import io.aide.android.model.measureEventsTelemetry
import io.aide.android.ui.formatCompactTokens
import io.aide.android.ui.formatTokPerSec
import io.aide.android.ui.shortUsageGroup
import org.junit.Assert.assertEquals
import org.junit.Test

class ComposerTelemetryTest {
    @Test
    fun compactTokenAndRateFormatting() {
        assertEquals("0", formatCompactTokens(0))
        assertEquals("840", formatCompactTokens(840))
        assertEquals("38.4K", formatCompactTokens(38_420))
        assertEquals("200K", formatCompactTokens(200_000))
        assertEquals("1.05M", formatCompactTokens(1_048_576))
        assertEquals("", formatTokPerSec(0.0))
        assertEquals("54.2", formatTokPerSec(54.24))
        assertEquals("129", formatTokPerSec(128.6))
        assertEquals("Gemini", shortUsageGroup("Gemini Models"))
        assertEquals("Claude/GPT", shortUsageGroup("Claude and GPT models"))
    }

    @Test
    fun measuresTurnUsageAndThroughputFromEvents() {
        val events = listOf(
            SessionEvent(seq = 1, ts = "2026-11-30T10:00:00Z", turnStarted = TurnStarted(asker = "owner")),
            SessionEvent(
                seq = 2,
                ts = "2026-11-30T10:00:04Z",
                turnCompleted = TurnCompleted(usage = SessionUsage(inputTokens = 36_000, outputTokens = 240, contextTokens = 30_000)),
            ),
        )
        val snap = measureEventsTelemetry(events)
        assertEquals(30_000L, snap.usedTokens)
        assertEquals(60.0, snap.tokPerSec, 0.001)
    }

    @Test
    fun summedTokensAreNotTheContextAndNoStartGivesNoRate() {
        // A tool-heavy turn's input adds up all its requests; it says no context, and its start isn't loaded.
        val events = listOf(
            SessionEvent(
                seq = 2,
                ts = "2026-11-30T10:01:40Z",
                turnCompleted = TurnCompleted(usage = SessionUsage(inputTokens = 960_000, outputTokens = 4_000)),
            ),
        )
        val snap = measureEventsTelemetry(events)
        assertEquals(0L, snap.usedTokens)
        assertEquals(0.0, snap.tokPerSec, 0.0)
    }
}
