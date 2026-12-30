package io.aide.android

import io.aide.android.api.AgentCheckFailure
import io.aide.android.api.AgentStatus
import io.aide.android.api.QuotaWarmup
import io.aide.android.model.checkFailureText
import io.aide.android.ui.quotaWarmupState
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.TimeZone

/** The app runs for days: once the phone's time zone changes (travel), the times it says are the new zone's. */
class TimeZoneTest {
    @Test fun clocksFollowThePhonesZone() {
        val was = TimeZone.getDefault()
        val check = AgentStatus("claude", lastFailure = AgentCheckFailure(at = "2026-12-01T09:20:00Z"))
        val warmup = QuotaWarmup(enabled = true, nextResetAt = "2026-12-01T09:20:00Z")
        try {
            for ((zone, clock) in listOf("Asia/Shanghai" to "17:20", "Asia/Kolkata" to "14:50")) {
                TimeZone.setDefault(TimeZone.getTimeZone(zone))
                assertTrue(checkFailureText(check).orEmpty(), checkFailureText(check).orEmpty().contains(clock))
                val shown = quotaWarmupState(warmup)
                assertTrue(shown, shown.contains(clock) || shown.contains(clock.replace("17:", "5:").replace("14:", "2:")))
            }
        } finally {
            TimeZone.setDefault(was)
        }
    }
}
