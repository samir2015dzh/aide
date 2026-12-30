package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.api.Room
import io.aide.android.api.RoomMember
import io.aide.android.api.RoomMessage
import io.aide.android.model.AppModel
import io.aide.android.ui.AideTheme
import io.aide.android.ui.DESIGNATED
import io.aide.android.ui.INDEPENDENT
import io.aide.android.ui.LIGHT
import io.aide.android.ui.MANUAL
import io.aide.android.ui.PARALLEL
import io.aide.android.ui.ROOM_MODES
import io.aide.android.ui.ROUNDTABLE
import io.aide.android.ui.RoomPage
import io.aide.android.ui.blindOpen
import io.aide.android.ui.modeName
import io.aide.android.ui.roomPlaceholder
import io.aide.android.ui.roomWakes
import java.util.Locale
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * A room's page is its messages (所有者 2026-12-30「1234都可以」): how it is run and who is in it each behind one tap in the
 * bar, a line over the messages only while there is something to do about it, and whom a message wakes in the box itself.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h1200dp-port-xxhdpi")
class RoomPageTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel
    @Volatile private var mode = ROUNDTABLE
    @Volatile private var run = ""
    @Volatile private var members = listOf("dsh" to "DSH", "muse" to "Muse")
    private val asked = java.util.Collections.synchronizedList(mutableListOf<Pair<String, String>>())

    private fun room() = """{"roomId":"r1","name":"发版评审","hostMachineId":"m1","mode":"$mode","maxRounds":6,"round":2,"run":"$run","lastLine":"Muse：可以发版","members":[${members.joinToString(",") { """{"botKey":"c:${it.first}","name":"${it.second}"}""" }}]}"""

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val call = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                asked += call to body
                val out = when (call) {
                    "ListRoomMessages" -> """{"room":${room()},"messages":[{"messageId":"m1","roomId":"r1","from":"owner","text":"可以发版了吗","at":"2026-12-11T06:00:00Z"}]}"""
                    "UpdateRoom" -> {
                        Regex(""""mode":"([A-Z_]+)"""").find(body)?.let { mode = it.groupValues[1] }
                        """{"room":${room()}}"""
                    }
                    "PauseRoom" -> { run = "ROOM_RUN_PAUSED"; """{"room":${room()}}""" }
                    else -> "{}"
                }
                return MockResponse().setBody(out).setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun said(text: String) = rule.onAllNodesWithContentDescription(text, substring = true).fetchSemanticsNodes().size
    private fun calls(name: String) = synchronized(asked) { asked.filter { it.first == name }.map { it.second } }
    private fun open() {
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { RoomPage(model, "m1", "r1", openSession = {}) {} } } }
        rule.waitUntil(5_000) { count("可以发版了吗") > 0 }
        rule.waitForIdle()
    }

    @Test fun nothingButItsMessagesOverThem() {
        open()
        for (gone in listOf("时间线", "手动 @", "并行并发", "轮次上限", "Muse：可以发版", "将叫醒")) assertEquals(gone, 0, count(gone))
        assertEquals("nothing runs: no line for it", 0, count("停止…"))
        rule.onNodeWithContentDescription("讨论方式：圆桌 · 6 轮").assertIsDisplayed()
        // The first in the order is woken when nobody is named: the box says so.
        assertTrue(count("在房间里说…（会叫醒 DSH）") > 0)
    }

    @Test fun theSixModesWithWhatTheyDo() {
        open()
        rule.onNodeWithContentDescription("讨论方式：圆桌 · 6 轮").performClick()
        rule.waitForIdle()
        ROOM_MODES.forEach { assertTrue(modeName(it), count(modeName(it)) > 0) }
        rule.onNodeWithText("各自作答，互相看不到", substring = true).assertExists()
        rule.onNodeWithText("轮次上限：最多 6 轮").assertExists()
        // The order it goes round in is changed here.
        rule.onNodeWithContentDescription("让 Muse 提前发言").performScrollTo().performClick()
        rule.waitUntil(5_000) { calls("UpdateRoom").size == 1 }
        assertTrue(calls("UpdateRoom").single().contains(""""speakerOrder":["c:muse","c:dsh"],"setSpeakerOrder":true"""))
        rule.onNode(hasText("手动 @") and hasText("只有你 @ 到的才会动", substring = true)).performScrollTo().performClick()
        rule.waitUntil(5_000) { said("讨论方式：手动 @") > 0 }
        rule.waitForIdle()
        assertEquals("its rounds go with it", 0, count("轮次上限："))
        rule.waitUntil(5_000) { count("只是说一句，不叫醒任何人") > 0 }
    }

    @Test fun whatRunsCanBeStoppedAndPaused() {
        run = "ROOM_RUN_RUNNING"
        open()
        rule.onNodeWithText("圆桌接力中 · 第 2/6 轮").assertIsDisplayed()
        rule.onNodeWithText("停止…").assertIsDisplayed()
        rule.onNodeWithText("暂停").performClick()
        rule.waitUntil(5_000) { count("继续") > 0 }
        rule.onNodeWithText("已暂停").assertIsDisplayed()
        run = ""
        rule.waitUntil(8_000) { count("继续") == 0 }
    }

    @Test fun itsMembersAndTheirStatesAreInTheMenu() {
        open()
        rule.onNodeWithContentDescription("更多操作").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("成员和状态").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("成员（2）").assertIsDisplayed()
    }

    @Test fun namingIsChipsWhileTheyFitElseOneButton() {
        open()
        rule.onNodeWithText("@Muse").performClick()
        rule.waitForIdle()
        assertTrue(count("（会叫醒 Muse）") > 0)
    }

    @Test fun manyMembersAreNamedFromOneButton() {
        members = (1..7).map { "b$it" to "代码助手 $it 号" }
        open()
        assertEquals(0, count("@代码助手 1 号"))
        rule.onNodeWithText("@ 点名").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("@代码助手 2 号").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("@代码助手 3 号").performClick()
        rule.waitForIdle()
        assertTrue("still open for more, and says how many", count("@ 2 个成员") > 0)
    }

    @Test fun whomAMessageWakesInEachMode() {
        val r = Room(roomId = "r", members = listOf("a", "b", "c").map { RoomMember(botKey = it, name = it.uppercase()) })
        fun wakes(mode: String, vararg named: String, room: Room = r) = roomWakes(room.copy(mode = mode), named.toList()).map { it.botKey }
        assertEquals(emptyList<String>(), wakes(MANUAL))
        assertEquals(listOf("a"), wakes(DESIGNATED))
        assertEquals(listOf("b"), wakes(DESIGNATED, room = r.copy(defaultSpeaker = "b")))
        for (all in listOf(PARALLEL, INDEPENDENT, LIGHT)) assertEquals(listOf("a", "b", "c"), wakes(all))
        assertEquals(listOf("c"), wakes(ROUNDTABLE, room = r.copy(speakerOrder = listOf("c", "a"))))
        for (any in ROOM_MODES) assertEquals(listOf("b"), wakes(any, "b"))
        assertEquals("在房间里说…（会叫醒 全部 3 个成员）", roomPlaceholder(r.copy(mode = PARALLEL), emptyList()))
        assertEquals("在房间里说…", roomPlaceholder(r.copy(mode = MANUAL), emptyList()))
    }

    @Test fun aBlindReviewIsRevealedOnlyWhileItsAnswersAreHeldBack() {
        val ask = RoomMessage(messageId = "m1", from = "owner", blindRoundId = "m1")
        val answer = RoomMessage(messageId = "m2", from = "a", blindRoundId = "m1", hiddenBlind = true)
        assertFalse(blindOpen(emptyList()))
        assertTrue(blindOpen(listOf(ask, answer)))
        assertFalse(blindOpen(listOf(ask, answer, RoomMessage(messageId = "m3", from = "system", blindRoundId = "m1", blindSummary = true))))
    }
}
