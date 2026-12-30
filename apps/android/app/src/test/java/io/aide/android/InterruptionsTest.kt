package io.aide.android

import io.aide.android.api.Failure
import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionStatus
import io.aide.android.api.TurnUnfinished
import io.aide.android.api.UnfinishedReason
import io.aide.android.model.continueMessageId
import io.aide.android.model.interruptionDetail
import io.aide.android.model.interruptionOf
import io.aide.android.model.interruptionResumes
import io.aide.android.model.interruptionTitle
import io.aide.android.model.interruptions
import io.aide.android.model.needsYou
import io.aide.android.model.pendingQueue
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.int
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File
import java.time.Instant
import java.time.ZoneOffset
import java.util.Locale

/** 「未完成」 (工单 #306): the cases packages/core (interruptions.test.ts) and the machine's first page (aide-session/src/sessionlist.rs) are checked against too. */
class InterruptionsTest {
    private val now = Instant.parse("2026-11-19T12:00:00Z")
    private val keep = Locale.getDefault()

    @Before fun chinese() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
    @After fun back() = Locale.setDefault(keep)

    private fun sessionOf(o: JsonObject): Session {
        val at = { k: String, sign: Long -> o[k]?.jsonPrimitive?.intOrNull?.let { now.plusSeconds(sign * it).toString() }.orEmpty() }
        return Session(
            sessionId = "s", agent = "claude",
            status = "SESSION_STATUS_" + o["status"]!!.jsonPrimitive.content,
            createdBy = o["created_by"]?.jsonPrimitive?.content ?: "owner",
            updatedAt = at("updated_ago", -1).ifEmpty { now.minusSeconds(5).toString() },
            progress = SessionProgress(lastEventAt = at("last_event_ago", -1), lastFailure = o["failure"]?.let { Failure(kind = "FAILURE_KIND_" + it.jsonPrimitive.content) }),
            unfinished = o["unfinished"]?.let { r -> TurnUnfinished(at = at("unfinished_ago", -1), reasons = r.jsonArray.map { UnfinishedReason("KIND_" + it.jsonPrimitive.content, "x") }) },
            quotaResumeAt = at("quota_resume_in", 1),
            interruptionDismissed = o["dismissed"]?.jsonPrimitive?.booleanOrNull ?: false,
        )
    }

    private fun failed(id: String, kind: String, ago: Long, status: String = SessionStatus.IDLE) = Session(
        sessionId = id, agent = "claude", status = status, createdBy = "owner", updatedAt = now.minusSeconds(ago).toString(),
        progress = SessionProgress(lastFailure = Failure(kind = "FAILURE_KIND_$kind", message = "raw: exit status 1")),
    )

    @Test fun theSharedCases() {
        val cases = Json.parseToJsonElement(File("../../../rust/crates/aide-session/testdata/interruptions.json").readText()).jsonObject["cases"]!!.jsonArray
        assertTrue(cases.isNotEmpty())
        for (c in cases.map { it.jsonObject }) {
            val name = c["name"]!!.jsonPrimitive.content
            val i = interruptionOf(sessionOf(c["session"]!!.jsonObject))
            val want = c["want"]!!.takeIf { it !is JsonNull }?.jsonObject
            assertEquals(name, want?.get("why")?.jsonPrimitive?.content, i?.why?.name?.lowercase())
            if (want == null || i == null) continue
            assertEquals(name, want["ago"]!!.jsonPrimitive.int.toLong(), now.epochSecond - i.at.epochSecond)
            assertEquals(name, want["resumes"]!!.jsonPrimitive.boolean, i.resumesAt != null)
            assertEquals(name, want["continues"]!!.jsonPrimitive.boolean, i.continues)
        }
    }

    @Test fun newestFirstAndNotOneItsRescueWentOnFrom() {
        val rescue = Session(sessionId = "rescue", status = SessionStatus.IDLE, rescuedFromSessionId = "taken")
        val list = interruptions(listOf(failed("old", "QUOTA", 300), failed("taken", "QUOTA", 200), rescue, failed("fresh", "INTERRUPTED", 100)))
        assertEquals(listOf("fresh", "old"), list.map { it.session.sessionId })
    }

    @Test fun oneFailurePutAwayWaitsOnTheOwnerNoMore() {
        val s = failed("s", "QUOTA", 60)
        assertTrue(needsYou(s) && pendingQueue(listOf(s)).size == 1)
        val away = s.copy(interruptionDismissed = true)
        assertFalse(needsYou(away) || pendingQueue(listOf(away)).isNotEmpty())
    }

    @Test fun oneMessageIdForAnInterruption() {
        val s = failed("s", "QUOTA", 60)
        assertEquals("continue-s-${now.minusSeconds(60).toEpochMilli()}", continueMessageId(s)) // an older machine
        assertEquals("continue-s-12", continueMessageId(s.copy(progress = s.progress!!.copy(lastEventSeq = 12))))
    }

    /** The desktop's words (interruptions.test.ts): the reason, then what there is to say of it; never the raw message. */
    @Test fun itsWords() {
        fun words(s: Session) = interruptionOf(s)!!.let { interruptionTitle(it.why) to interruptionDetail(it, now, ZoneOffset.UTC) }
        assertEquals("手动停止" to "", words(failed("s", "INTERRUPTED", 1)))
        assertEquals("进程退出" to "Claude Code 意外退出了", words(failed("s", "AGENT_CRASHED", 1, SessionStatus.CRASHED)))
        assertEquals("网络断开" to "Claude Code 无法连接网络", words(failed("s", "NETWORK", 1)))
        assertEquals("出错停下" to "本轮执行已超时", words(failed("s", "TIMEOUT", 1)))
        assertEquals("原因未知" to "没有记下是什么让它停下的，打开会话看看", words(failed("s", "FROM_A_NEWER_MACHINE", 1)))
        val quota = failed("s", "QUOTA", 1).let { it.copy(progress = it.progress!!.copy(lastFailure = it.progress!!.lastFailure!!.copy(resetsAt = "2026-11-19T18:05:00Z", resetSource = "RESET_SOURCE_AGENT"))) }
        assertEquals("额度用完" to "Claude Code 的额度已用完 · 额度约 18:05 恢复", words(quota))
        val resumes = quota.copy(quotaResumeAt = "2026-11-19T18:05:00Z")
        assertEquals("额度用完" to "Claude Code 的额度已用完", words(resumes))
        assertEquals("等待自动续跑（18:05）", interruptionResumes(interruptionOf(resumes)!!.resumesAt!!, now, ZoneOffset.UTC))
    }
}
