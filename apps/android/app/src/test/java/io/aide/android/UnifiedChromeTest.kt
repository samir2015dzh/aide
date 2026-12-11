package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AntigravitySession
import io.aide.android.api.AntigravitySessionEntry
import io.aide.android.api.LocalApi
import io.aide.android.model.AppModel
import io.aide.android.ui.AideTheme
import io.aide.android.ui.AntigravitySessionPage
import io.aide.android.ui.RoomPage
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

/**
 * 安卓 UI 统一稿 A/B (2026-12-11): a page's bar holds only icons on its right, deleting in the ⋯ menu, red, still
 * asking first; a read-only session page has the same strip under its bar and says at its foot where it can go on.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class UnifiedChromeTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel

    private val room = """{"roomId":"r1","name":"发版评审","hostMachineId":"m1","mode":"ROOM_MODE_MANUAL","members":[{"botKey":"c:muse","address":"muse","name":"Muse"}]}"""

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val out = when (request.path.orEmpty().substringAfterLast('/')) {
                    "ListRoomMessages" -> """{"room":$room,"messages":[{"messageId":"m1","roomId":"r1","from":"owner","text":"可以发版了吗","at":"2026-12-11T06:00:00Z"}]}"""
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

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size

    @Test fun aRoomsDeleteIsInItsMoreMenuAndStillAsks() {
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { RoomPage(model, "m1", "r1", openSession = {}) {} } } }
        rule.waitUntil(5_000) { count("可以发版了吗") > 0 }
        // No red word in the bar any more.
        assertEquals(0, count("删除"))
        rule.onNodeWithContentDescription("更多操作").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("删除房间…").assertIsDisplayed().performClick()
        rule.waitForIdle()
        rule.onNodeWithText("删除房间「发版评审」？").assertIsDisplayed()
    }

    @Test fun anAntigravityPageHasTheStripTheIconAndTheReadOnlyFoot() {
        val entry = AntigravitySessionEntry("m1", "workstation", AntigravitySession(sessionId = "agy-1", title = "重构同步层", cwd = "/repo/aide", source = "brain"))
        rule.setContent { AideTheme { AntigravitySessionPage(model, entry, back = {}) } }
        rule.waitForIdle()
        assertTrue(rule.onAllNodes(hasText("/repo/aide") and hasText("只读")).fetchSemanticsNodes().isNotEmpty())
        rule.onNodeWithContentDescription("会话细账").assertIsDisplayed()
        assertEquals(0, count("会话细账"))
        assertEquals(1, count("只读：在电脑上的 Antigravity 里继续"))
    }
}
