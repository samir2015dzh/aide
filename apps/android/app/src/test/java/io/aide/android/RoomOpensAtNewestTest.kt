package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.model.AppModel
import io.aide.android.ui.AideTheme
import io.aide.android.ui.RoomPage
import java.time.Instant
import java.util.Locale
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * 工单 #244: a room's page opens on its newest messages, a read-only conversation between agents (shadow) and every
 * other room alike, as a session's page does; the oldest of a long room is above, out of view. Scrolled up, the order
 * holds, nothing shows twice, and a message coming in does not pull the view down (工单 #241); the owner's own message
 * takes the page to its end.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w360dp-h800dp-port-xxhdpi")
class RoomOpensAtNewestTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel

    private val shadowRoom = """{"roomId":"room_shadow_a","name":"Muse ↔ Hermes","hostMachineId":"m1","shadow":true,"members":[{"botKey":"c:muse","name":"Muse"},{"botKey":"c:hermes","name":"Hermes"}]}"""
    private val plainRoom = """{"roomId":"r1","name":"发版评审","hostMachineId":"m1","mode":"ROOM_MODE_MANUAL","members":[{"botKey":"c:muse","address":"muse","name":"Muse"}]}"""

    // What the host holds, oldest first; it gives the newest 200, as asked (ListRoomMessagesRequest.limit).
    @Volatile private var count = 200
    @Volatile private var room = plainRoom
    private val base = Instant.parse("2026-12-01T08:00:00Z")

    private fun word(i: Int) = "第%03d条".format(i)

    // The owner's own, once said: the number it went in as.
    @Volatile private var said = 0

    private fun message(i: Int): String {
        val at = base.plusSeconds(i * 60L)
        return if (i == said) {
            """{"messageId":"m$i","roomId":"r1","from":"owner","text":"我刚说的","at":"$at"}"""
        } else if (room == shadowRoom) {
            val (from, to) = if (i % 2 == 0) "Muse" to "Hermes" else "Hermes" to "Muse"
            """{"messageId":"s$i","roomId":"room_shadow_a","from":"c:${from.lowercase()}","fromName":"$from","toName":"$to","text":"${word(i)}","at":"$at"}"""
        } else if (i % 2 == 0) {
            """{"messageId":"m$i","roomId":"r1","from":"owner","text":"${word(i)}","at":"$at"}"""
        } else {
            """{"messageId":"m$i","roomId":"r1","from":"c:muse","fromName":"Muse","text":"${word(i)}","at":"$at"}"""
        }
    }

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val out = when (request.path.orEmpty().substringAfterLast('/')) {
                    "ListRoomMessages" -> {
                        val n = count
                        """{"room":$room,"messages":[${(maxOf(1, n - 199)..n).joinToString(",") { message(it) }}]}"""
                    }
                    "PostRoomMessage" -> {
                        count += 1
                        said = count
                        message(count)
                    }
                    "MarkRoomSeen" -> room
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

    private fun show(roomId: String) {
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { RoomPage(model, "m1", roomId, openSession = {}) {} } } }
        rule.waitUntil(5_000) { rule.onAllNodesWithText(word(count)).fetchSemanticsNodes().isNotEmpty() }
        rule.waitForIdle()
    }

    private fun displayed(text: String) = runCatching { rule.onNodeWithText(text).assertIsDisplayed() }.isSuccess

    private fun pills() = rule.onAllNodesWithContentDescription("回到底部", substring = true).fetchSemanticsNodes().size

    private fun opensAtNewest() {
        assertTrue("the newest is in view on opening", displayed(word(200)))
        assertTrue("the one before it too", displayed(word(199)))
        assertTrue("the oldest is not", !displayed(word(1)))
        assertTrue("nor the room's head", !displayed("时间线"))
        assertEquals("at the end: no button to it", 0, pills())
    }

    @Test fun shadowConversationOpensAtItsNewest() {
        room = shadowRoom
        show("room_shadow_a")
        // Read-only: no composer, the note in its place (the head's own tag is above, out of view).
        rule.onNodeWithText("只读影子对话", substring = true).assertIsDisplayed()
        opensAtNewest()
    }

    @Test fun roomOpensAtItsNewestAndKeepsItsOrderScrolledUp() {
        show("r1")
        opensAtNewest()

        // The owner scrolls up, then to the room's top: the oldest first, each once, in order; the button shows.
        rule.onNode(hasScrollToIndexAction()).performTouchInput { swipeDown() }
        rule.waitForIdle()
        rule.onNode(hasScrollToIndexAction()).performScrollToIndex(0)
        rule.waitForIdle()
        assertEquals("held where the owner went", 1, pills())
        val tops = (1..4).map { i ->
            val nodes = rule.onAllNodesWithText(word(i)).fetchSemanticsNodes()
            assertEquals("${word(i)} shows once", 1, nodes.size)
            rule.onNodeWithText(word(i)).assertIsDisplayed().getUnclippedBoundsInRoot().top
        }
        assertEquals("oldest first, as they were said", tops.sorted(), tops)

        // A message comes in (the host now gives 002…201): the view is not pulled down; it is counted.
        count = 201
        rule.mainClock.advanceTimeBy(3_500)
        rule.waitUntil(5_000) { rule.onAllNodesWithContentDescription("1 条新消息", substring = true).fetchSemanticsNodes().isNotEmpty() }
        assertTrue("not pulled down", displayed(word(2)) && !displayed(word(201)))
        assertEquals("each once", 1, rule.onAllNodesWithText(word(2)).fetchSemanticsNodes().size)

        // The owner says something: to the end, where it is.
        rule.onNode(hasSetTextAction()).performTextReplacement("我刚说的")
        rule.onNodeWithContentDescription("发送").performClick()
        rule.waitUntil(5_000) { displayed("我刚说的") }
        rule.waitUntil(5_000) { pills() == 0 }
        assertTrue("the end in view", displayed(word(201)))
    }
}
