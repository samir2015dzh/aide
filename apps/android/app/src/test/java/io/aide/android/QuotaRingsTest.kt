package io.aide.android

import io.aide.android.api.UsageWindow
import io.aide.android.model.QuotaTone
import io.aide.android.model.quotaRings
import io.aide.android.model.quotaTone
import io.aide.android.model.remainingPct
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** 工单 #304: the composer's plan usage as two rings, outer the five hours and inner the week, each what is left. */
class QuotaRingsTest {
    private fun w(key: String, used: Double, label: String = "", exhausts: Boolean = false) =
        UsageWindow(key = key, utilization = used, label = label, exhaustsBeforeReset = exhausts)

    @Test fun outerFiveHoursInnerFullestWeek() {
        val r = quotaRings(listOf(w("seven_day", 40.0), w("five_hour", 20.0), w("seven_day_opus", 70.0)))
        assertEquals("five_hour", r.outer?.key)
        assertEquals("seven_day_opus", r.inner?.key)
    }

    @Test fun oneRingOrTheFullestWindow() {
        val week = quotaRings(listOf(w("seven_day", 40.0)))
        assertNull(week.outer)
        assertEquals("seven_day", week.inner?.key)
        assertEquals("window_60m", quotaRings(listOf(w("window_1440m", 10.0), w("window_60m", 30.0))).outer?.key)
        assertNull(quotaRings(emptyList()).outer)
    }

    @Test fun groupsOfModelsTheFullestGroup() {
        val r = quotaRings(listOf(w("seven_day", 9.0, "Gemini Models"), w("seven_day", 55.0, "Claude and GPT models")))
        assertEquals("Claude and GPT models", r.inner?.label)
    }

    @Test fun tone() {
        assertEquals(QuotaTone.Ok, quotaTone(w("five_hour", 20.0)))
        assertEquals(QuotaTone.Warn, quotaTone(w("five_hour", 20.0, exhausts = true)))
        assertEquals(QuotaTone.Warn, quotaTone(w("five_hour", 85.0)))
        assertEquals(QuotaTone.Full, quotaTone(w("five_hour", 100.0)))
    }

    @Test fun whatIsLeft() {
        assertEquals(36, remainingPct(63.6))
        assertEquals(100, remainingPct(0.0))
        assertEquals(100, remainingPct(-3.0))
        assertEquals(0, remainingPct(130.0))
        assertEquals(100, remainingPct(Double.NaN))
    }
}
