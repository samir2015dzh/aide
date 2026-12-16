package io.aide.android

import io.aide.android.api.ConnectClient
import io.aide.android.api.ReceiptRecipient
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.TurnUnfinished
import io.aide.android.api.UnfinishedReason
import io.aide.android.model.receiptKindTitle
import io.aide.android.model.receiptStateTitle
import io.aide.android.model.receiptTurnLine
import io.aide.android.model.receiptWorst
import io.aide.android.model.unfinishedChip
import io.aide.android.model.unfinishedLine
import io.aide.android.model.unfinishedReasons
import io.aide.android.model.unfinishedShown
import io.aide.android.model.unfinishedTitle
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File
import java.util.Locale

/**
 * 工单 #277: a turn that ended without its work being done, and where its receipt went, in the desktop's words
 * (packages/core unfinished.ts), and what the app reads of it from a real core (unfinished277-recorded.json, from e2e
 * TestAndroidUnfinishedTurn; a fresh one from AIDE_ANDROID_UNFINISHED_RECORD when set).
 */
class UnfinishedTest {
    private val was = Locale.getDefault()

    @Before fun zh() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    @After fun back() = Locale.setDefault(was)

    private val reasons = listOf(
        UnfinishedReason(UnfinishedReason.BACKGROUND, "采集端分支任务"),
        UnfinishedReason(UnfinishedReason.SAYS_UNFINISHED, "两个分支任务还在跑"),
    )

    @Test fun noneWhileATurnRunsAndNotTheBackgroundsOwn() {
        val s = Session(sessionId = "s1", status = SessionStatus.IDLE, unfinished = TurnUnfinished(1, reasons))
        assertEquals(reasons, unfinishedReasons(s))
        // The background chip and tip say that one (工单 #276).
        assertEquals(listOf(reasons[1]), unfinishedShown(s))
        assertEquals(emptyList<UnfinishedReason>(), unfinishedReasons(s.copy(status = SessionStatus.RUNNING)))
        assertEquals(emptyList<UnfinishedReason>(), unfinishedShown(s.copy(unfinished = TurnUnfinished(1, reasons.take(1)))))
        assertEquals(emptyList<UnfinishedReason>(), unfinishedShown(s.copy(unfinished = null)))
    }

    @Test fun theWordsInChinese() {
        assertEquals("未做完", unfinishedChip())
        assertEquals("这一轮结束了，但活没干完", unfinishedTitle())
        assertEquals("它自己说还没做完：两个分支任务还在跑", unfinishedLine(reasons[1]))
        assertEquals("约定的产物缺：report.md、dist/app", unfinishedLine(UnfinishedReason(UnfinishedReason.OUTPUTS_MISSING, "report.md, dist/app")))
        assertEquals("约定要开 PR，分支 aide/s_1 上没有", unfinishedLine(UnfinishedReason(UnfinishedReason.NO_PULL_REQUEST, "aide/s_1")))
        assertEquals("约定要开 PR，但它在项目目录里干活，没有自己的分支", unfinishedLine(UnfinishedReason(UnfinishedReason.NO_PULL_REQUEST, "")))
        assertEquals("后台任务随进程停止，不会再唤醒会话：a", unfinishedLine(UnfinishedReason(UnfinishedReason.BACKGROUND_STOPPED, "a")))
        assertEquals("已送达", receiptStateTitle(ReceiptRecipient.SENT))
        assertEquals("等待中继", receiptStateTitle(ReceiptRecipient.WAITING))
        assertEquals("投递失败", receiptStateTitle(ReceiptRecipient.DROPPED))
        assertEquals("已读并汇报", receiptStateTitle(ReceiptRecipient.HANDLED))
        assertEquals("被打断", receiptKindTitle("interrupted"))
        assertEquals("第 1 轮结束时的回执 · 未做完", receiptTurnLine(1, "turn_unfinished"))
    }

    @Test fun theWordsInEnglish() {
        Locale.setDefault(Locale.ENGLISH)
        assertEquals("Unfinished", unfinishedChip())
        assertEquals("It says it isn't done: x", unfinishedLine(UnfinishedReason(UnfinishedReason.SAYS_UNFINISHED, "x")))
        assertEquals("Expected outputs missing: a, b", unfinishedLine(UnfinishedReason(UnfinishedReason.OUTPUTS_MISSING, "a, b")))
        assertEquals("Receipt of turn 2 · Done", receiptTurnLine(2, "turn_done"))
    }

    @Test fun theWorstStateIsTheBadge() {
        fun r(vararg states: String) = states.map { ReceiptRecipient(inbox = "c_$it", state = it) }
        assertEquals(ReceiptRecipient.SENT, receiptWorst(r(ReceiptRecipient.SENT)))
        assertEquals(ReceiptRecipient.WAITING, receiptWorst(r(ReceiptRecipient.SENT, ReceiptRecipient.WAITING)))
        assertEquals(ReceiptRecipient.DROPPED, receiptWorst(r(ReceiptRecipient.WAITING, ReceiptRecipient.DROPPED, ReceiptRecipient.SENT)))
        assertEquals(ReceiptRecipient.HANDLED, receiptWorst(r(ReceiptRecipient.HANDLED)))
        assertEquals(ReceiptRecipient.SENT, receiptWorst(r(ReceiptRecipient.HANDLED, ReceiptRecipient.SENT)))
    }

    @Test fun whatARealCoreSaid() {
        val doc = recorded()
        val json = ConnectClient.json
        val unfinished = json.decodeFromJsonElement(Session.serializer(), doc["unfinished"]!!)
        assertTrue(unfinished.expectPullRequest)
        assertEquals(listOf(UnfinishedReason.SAYS_UNFINISHED, UnfinishedReason.NO_PULL_REQUEST), unfinishedShown(unfinished).map { it.kind })
        assertEquals("aide/${unfinished.sessionId}", unfinishedShown(unfinished)[1].detail)
        val r = unfinished.receipt!!
        assertEquals(1, r.turn)
        assertEquals("turn_unfinished", r.kind)
        assertEquals("muse", r.recipients.single().name)
        assertEquals(ReceiptRecipient.SENT, r.recipients.single().state)
        assertEquals(unfinished.createdBy, r.recipients.single().inbox)
        val done = json.decodeFromJsonElement(Session.serializer(), doc["done"]!!)
        assertNull(done.unfinished)
        assertEquals("turn_done", done.receipt!!.kind)
    }

    companion object {
        /** The phone's reads in e2e TestAndroidUnfinishedTurn. */
        fun recorded(): JsonObject {
            val text = System.getenv("AIDE_ANDROID_UNFINISHED_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
                ?: UnfinishedTest::class.java.getResource("/unfinished277-recorded.json")!!.readText()
            return ConnectClient.json.parseToJsonElement(text).jsonObject
        }
    }
}
