package io.aide.android

import io.aide.android.api.BackgroundStopped
import io.aide.android.api.ConnectClient
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionStatus
import io.aide.android.api.TurnStarted
import io.aide.android.model.Item
import io.aide.android.model.Transcript
import io.aide.android.model.backgroundChip
import io.aide.android.model.backgroundStoppedLine
import io.aide.android.model.backgroundStoppedTitle
import io.aide.android.model.backgroundTip
import io.aide.android.model.backgroundTipNote
import io.aide.android.model.backgroundWaiting
import io.aide.android.model.wokenTitle
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File
import java.util.Locale

/**
 * 工单 #276: work a session's agent left running in the background between turns, in the desktop's words, and what
 * the app reads of it from a real core (background276-recorded.json, from e2e TestAndroidBackgroundWork; a fresh one
 * from AIDE_ANDROID_BACKGROUND_RECORD when set).
 */
class BackgroundWorkTest {
    private val was = Locale.getDefault()

    @Before fun zh() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    @After fun back() = Locale.setDefault(was)

    @Test fun waitingOnlyBetweenTurns() {
        val s = Session(sessionId = "s1", status = SessionStatus.IDLE, backgroundTasks = listOf("verify at 21:00"))
        assertEquals(listOf("verify at 21:00"), backgroundWaiting(s))
        assertEquals(emptyList<String>(), backgroundWaiting(s.copy(status = SessionStatus.RUNNING)))
        assertEquals(emptyList<String>(), backgroundWaiting(s.copy(backgroundTasks = emptyList())))
    }

    @Test fun theWordsInChinese() {
        assertEquals("后台 · 1", backgroundChip(1))
        assertEquals("后台还在跑：verify at 21:00、watch the build", backgroundTip(listOf("verify at 21:00", "watch the build")))
        assertEquals("跑完会话会自己接着做。这段时间进程保留，最长 2 小时。", backgroundTipNote())
        assertEquals("后台任务结束，自动续跑 · 第 2 轮", wokenTitle(2))
        assertEquals("在 DSH Desktop 里接着做了 · 第 2 轮", wokenTitle(2, "DSH Desktop"))
        assertEquals("后台任务随进程停止，不会再唤醒会话", backgroundStoppedTitle())
        assertEquals("verify at 21:00 · 空闲超过 2 小时，进程已收回。要继续就发一条消息。", backgroundStoppedLine(listOf("verify at 21:00"), "idle"))
        assertEquals("a、b · 进程已停止。要继续就发一条消息。", backgroundStoppedLine(listOf("a", "b"), "released"))
        assertEquals("a · 进程已退出。要继续就发一条消息。", backgroundStoppedLine(listOf("a"), "exited"))
        assertEquals("a · 进程已退出。要继续就发一条消息。", backgroundStoppedLine(listOf("a"), ""))
    }

    @Test fun theWordsInEnglish() {
        Locale.setDefault(Locale.ENGLISH)
        assertEquals("Background · 2", backgroundChip(2))
        assertEquals("Still running in the background: a, b", backgroundTip(listOf("a", "b")))
        assertEquals("Background work ended, picked up by itself · turn 3", wokenTitle(3))
        assertEquals("a · The process was stopped. Send a message to go on.", backgroundStoppedLine(listOf("a"), "released"))
    }

    @Test fun theConversationTellsTheTurnItBeganByItselfAndTheWorkStopped() {
        val t = Transcript()
        t.add(SessionEvent(seq = 1, turnStarted = TurnStarted(turn = 1, asker = "owner")))
        t.add(SessionEvent(seq = 2, turnStarted = TurnStarted(turn = 2, woken = true, wokenBy = "verify at 21:00 completed")))
        t.add(SessionEvent(seq = 3, backgroundStopped = BackgroundStopped(listOf("watch the build"), "idle")))
        assertEquals(listOf(Item.Woken("e2", 2, "verify at 21:00 completed"), Item.Stopped("e3", BackgroundStopped(listOf("watch the build"), "idle"))), t.items())
    }

    @Test fun whatARealCoreSaid() {
        val doc = recorded()
        val json = ConnectClient.json
        val waiting = json.decodeFromJsonElement(Session.serializer(), doc["waiting"]!!)
        assertEquals(listOf("verify at 21:00"), backgroundWaiting(waiting))
        assertEquals(emptyList<String>(), json.decodeFromJsonElement(Session.serializer(), doc["woken"]!!).backgroundTasks)
        val woken = Transcript().apply { json.decodeFromJsonElement(ListSerializer(SessionEvent.serializer()), doc["wokenEvents"]!!).forEach(::add) }.items()
        assertTrue(woken.toString(), woken.any { it is Item.Woken && it.turn == 2 && it.by == "verify at 21:00 completed" })
        val stopped = Transcript().apply { json.decodeFromJsonElement(ListSerializer(SessionEvent.serializer()), doc["stoppedEvents"]!!).forEach(::add) }.items()
        assertEquals(BackgroundStopped(listOf("watch the build"), "released"), stopped.filterIsInstance<Item.Stopped>().single().info)
    }

    companion object {
        /** The phone's reads in e2e TestAndroidBackgroundWork. */
        fun recorded(): JsonObject {
            val text = System.getenv("AIDE_ANDROID_BACKGROUND_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
                ?: BackgroundWorkTest::class.java.getResource("/background276-recorded.json")!!.readText()
            return ConnectClient.json.parseToJsonElement(text).jsonObject
        }
    }
}
