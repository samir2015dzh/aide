package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.api.RoomDelivery
import io.aide.android.api.RoomMessage
import io.aide.android.model.AppModel
import io.aide.android.model.reachedNobody
import io.aide.android.ui.AideTheme
import io.aide.android.ui.RoomPage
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
import org.robolectric.annotation.GraphicsMode

/**
 * 工单 #233: the owner's message that did not reach its agent. 重发 sends that message again in its place (its id goes as
 * resendOf, and what comes back takes its place: no second bubble beside one failed for good); one that reached nobody
 * can be deleted, asked first, and goes from the page.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w360dp-h800dp-port-xxhdpi")
class ResendInPlaceTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel

    // After 重发 (or 删除) the host has it so: what ListRoomMessages gives from then on.
    @Volatile private var resent = false
    @Volatile private var deleted = false

    private val room = """{"roomId":"r1","name":"Hermes Agent","hostMachineId":"m1","mode":"ROOM_MODE_LIGHT","members":[{"botKey":"c:c_h","address":"c_h","name":"Hermes Agent"}]}"""
    private val failed = """{"messageId":"old","roomId":"r1","from":"owner","text":"旧的测试","at":"2026-11-23T10:00:00Z","lightChat":true,"deliveries":[{"botKey":"c:c_h","state":"ROOM_DELIVERY_STATE_FAILED","reason":"没送到 Hermes Agent：它那边的 Aide 还收不了消息（多半要更新）。更新后可以重发。","copyId":"cp1"}]}"""
    private val later = """{"messageId":"later","roomId":"r1","from":"owner","text":"后来的一句","at":"2026-11-26T10:00:00Z","lightChat":true,"deliveries":[{"botKey":"c:c_h","state":"ROOM_DELIVERY_STATE_REPLIED","copyId":"cp2"}]}"""
    private val sent = """{"messageId":"old","roomId":"r1","from":"owner","text":"旧的测试","at":"2026-12-01T10:00:00Z","lightChat":true,"deliveries":[{"botKey":"c:c_h","state":"ROOM_DELIVERY_STATE_SENT","copyId":"cp3"}]}"""

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += body }
                val out = when (method) {
                    "ListRoomMessages" -> when {
                        deleted -> """{"room":$room,"messages":[$later]}"""
                        resent -> """{"room":$room,"messages":[$later,$sent]}"""
                        else -> """{"room":$room,"messages":[$failed,$later]}"""
                    }
                    "PostRoomMessage" -> { resent = true; sent }
                    "DeleteRoomMessage" -> { deleted = true; "{}" }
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

    private fun show() {
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { RoomPage(model, "m1", "r1", openSession = {}) {} } } }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("旧的测试").fetchSemanticsNodes().isNotEmpty() }
    }

    private fun calls(method: String) = synchronized(asked) { asked[method].orEmpty().toList() }

    @Test fun resendGoesInPlace() {
        show()
        rule.onNodeWithText("重发").performClick()
        rule.waitUntil(5_000) { calls("PostRoomMessage").isNotEmpty() }
        val req = calls("PostRoomMessage").single()
        assertTrue(req, req.contains("\"resendOf\":\"old\""))
        assertTrue(req, req.contains("\"lightChat\":true"))
        // The same message, delivered now: one bubble, no failure, nothing more to resend.
        rule.waitUntil(5_000) { rule.onAllNodesWithText("重发").fetchSemanticsNodes().isEmpty() }
        assertEquals(1, rule.onAllNodesWithText("旧的测试").fetchSemanticsNodes().size)
        assertTrue(rule.onAllNodesWithText("没送到 Hermes Agent", substring = true).fetchSemanticsNodes().isEmpty())
    }

    @Test fun deleteTakesItBack() {
        show()
        rule.onNodeWithText("删除消息").performClick()
        rule.waitUntil(5_000) { rule.onAllNodesWithText("删除这条消息？").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(calls("DeleteRoomMessage").isEmpty()) // asked first
        rule.onNode(hasText("删除") and hasAnyAncestor(isDialog())).performClick()
        rule.waitUntil(5_000) { calls("DeleteRoomMessage").isNotEmpty() }
        val req = calls("DeleteRoomMessage").single()
        assertTrue(req, req.contains("\"messageId\":\"old\"") && req.contains("\"roomId\":\"r1\""))
        rule.waitUntil(5_000) { rule.onAllNodesWithText("旧的测试").fetchSemanticsNodes().isEmpty() }
    }

    /** Only one that reached nobody offers 删除: one that reached someone is part of the conversation. */
    @Test fun deleteOnlyWhenReachedNobody() {
        fun own(vararg states: String) = RoomMessage(messageId = "x", from = "owner", text = "t", deliveries = states.map { RoomDelivery(botKey = "b$it", state = it) })
        assertTrue(reachedNobody(own("ROOM_DELIVERY_STATE_FAILED")))
        assertFalse(reachedNobody(own("ROOM_DELIVERY_STATE_FAILED", "ROOM_DELIVERY_STATE_SENT")))
    }
}
