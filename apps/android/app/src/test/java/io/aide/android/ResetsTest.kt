package io.aide.android

import io.aide.android.api.Failure
import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.model.ResetLine
import io.aide.android.model.ResumeLine
import io.aide.android.model.autoResumeLine
import io.aide.android.model.clockAt
import io.aide.android.model.estimateHint
import io.aide.android.model.resetLine
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import java.time.LocalDateTime
import java.time.ZoneId
import java.util.Locale

/** 工单 #293, as the desktop's resets.test.ts: a failure's times and the automatic resume, in the phone's words. */
class ResetsTest {
    private val zone = ZoneId.of("Asia/Shanghai")
    private val now = at(10, 0)
    private fun at(h: Int, m: Int = 0, day: Int = 17) = LocalDateTime.of(2026, 12, day, h, m).atZone(zone).toInstant()
    private fun ts(h: Int, m: Int = 0, day: Int = 17) = at(h, m, day).toString()

    @Before fun zh() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    @Test fun anExactResetTodayAndAnotherDay() {
        assertEquals(ResetLine("额度约 14:05 恢复", false), resetLine("FAILURE_KIND_QUOTA", ts(14, 5), "RESET_SOURCE_AGENT", now, zone))
        assertEquals(ResetLine("额度约 12月20日 09:30 恢复", false), resetLine("FAILURE_KIND_QUOTA", ts(9, 30, 20), "RESET_SOURCE_USAGE_WINDOW", now, zone))
    }

    @Test fun anEstimateReadsApart() {
        assertEquals(ResetLine("额度预计 10:15 前后恢复（估算）", true), resetLine("FAILURE_KIND_QUOTA", ts(10, 15), "RESET_SOURCE_ESTIMATE", now, zone))
        assertEquals("Claude Code 没说额度何时恢复，这是估算，以实际为准。", estimateHint("Claude Code"))
    }

    @Test fun aResetGoneBy() {
        assertEquals("额度应已在 09:00 恢复", resetLine("FAILURE_KIND_QUOTA", ts(9), "RESET_SOURCE_AGENT", now, zone)?.text)
        assertEquals("额度预计已在 09:00 前后恢复（估算）", resetLine("FAILURE_KIND_QUOTA", ts(9), "RESET_SOURCE_ESTIMATE", now, zone)?.text)
    }

    @Test fun aRateLimitAndTheMachinesRetry() {
        assertEquals("约 10:01 可再试", resetLine("FAILURE_KIND_RATE_LIMIT", ts(10, 1), "RESET_SOURCE_AGENT", now, zone)?.text)
        assertEquals(ResetLine("10:02 自动重试", false), resetLine("FAILURE_KIND_RATE_LIMIT", ts(10, 2), "RESET_SOURCE_RETRY", now, zone))
        assertNull(resetLine("FAILURE_KIND_RATE_LIMIT", ts(9, 59), "RESET_SOURCE_RETRY", now, zone))
        assertNull(resetLine("FAILURE_KIND_QUOTA", "", "", now, zone))
    }

    @Test fun theAutomaticResume() {
        fun quota(resume: String = "", kind: String = "FAILURE_KIND_QUOTA") =
            Session(progress = SessionProgress(lastFailure = Failure(kind = kind, resetsAt = ts(14), resetSource = "RESET_SOURCE_AGENT")), quotaResumeAt = resume)
        assertEquals(ResumeLine("已安排自动续跑（14:00）", true), autoResumeLine(quota(ts(14)), true, now, zone))
        assertEquals("已安排自动续跑（12月18日 08:00）", autoResumeLine(quota(ts(8, 0, 18)), null, now, zone)?.text)
        assertEquals(ResumeLine("未开启自动续跑（去电脑端 Aide 设置 → 通用 → 额度开启）", false), autoResumeLine(quota(), false, now, zone))
        assertNull(autoResumeLine(quota(), true, now, zone))
        assertNull(autoResumeLine(quota(), null, now, zone))
        assertNull(autoResumeLine(quota(kind = "FAILURE_KIND_RATE_LIMIT"), false, now, zone))
    }

    @Test fun aTimeOnAnotherDayHasItsDate() {
        assertEquals("23:59", clockAt(at(23, 59), now, zone))
        assertEquals("12月18日 00:01", clockAt(at(0, 1, 18), now, zone))
    }
}
