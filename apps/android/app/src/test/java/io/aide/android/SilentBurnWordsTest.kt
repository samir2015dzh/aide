package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.SilentBurnAlert
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.burnText
import io.aide.android.ui.AideTheme
import io.aide.android.ui.PageFeedback
import io.aide.android.ui.SilentBurnAlerts
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.Json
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
import java.time.Instant
import java.util.Locale

/**
 * 工单 #243: a silent burn says in words what uses quota and its evidence — when it was last at it, what it used
 * between turns — with the finished turns' own use said apart, never the machine's English alone; 立即停止 says in
 * place what became of it.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class SilentBurnWordsTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private val asked = mutableListOf<String>()
    private val now = Instant.now()
    private val wake = SilentBurnAlert(
        sessionId = "s_bg", title = "润色发版说明", agent = "antigravity", kind = "background_activity",
        unattendedSince = now.minusSeconds(400).toString(), lastActivityAt = now.minusSeconds(180).toString(), wakes = 2,
        turnInputTokens = 60_000, turnOutputTokens = 9_000, turnCostUsd = 0.21, agentProcess = true,
        detail = "agent went on by itself between turns 2 time(s), last at 2026-12-05T12:00:00Z",
    )

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                synchronized(asked) { asked += request.path.orEmpty().substringAfterLast('/') }
                val s = Session(sessionId = "s_bg", machineId = "m1", agent = "antigravity", status = SessionStatus.IDLE, title = "润色发版说明")
                return MockResponse().setBody("{\"session\":${Json.encodeToString(Session.serializer(), s)}}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
    }

    @After fun tearDown() = server.shutdown()

    @Test fun backgroundActivityInWords() {
        val said = burnText(wake, now)
        assertTrue(said.what, said.what.contains("回合之外 agent 自己又干了 2 次活"))
        assertTrue(said.evidence, said.evidence.contains("最近一次活动 3 分钟前"))
        assertTrue(said.evidence, said.evidence.contains("agent 未上报用量"))
        assertEquals("已完成回合用量 69K token（不是后台消耗） · ~$0.21", said.turnUse)
        assertFalse(said.what + said.evidence, (said.what + said.evidence).contains("consuming quota"))
    }

    @Test fun stopNowSaysWhatBecameOfItInPlace() {
        val model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        val world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.26", account = "owner"),
            machines = listOf(Machine(machineId = "m1", machineName = "alexwork", online = true, status = MachineStatus(platform = "windows/amd64", silentBurns = listOf(wake)))),
            watched = true,
        )
        rule.setContent {
            AideTheme {
                Scaffold(Modifier.fillMaxSize(), snackbarHost = { PageFeedback(model) }, containerColor = MaterialTheme.colorScheme.background) { pad ->
                    androidx.compose.foundation.layout.Box(Modifier.padding(pad)) { SilentBurnAlerts(model) }
                }
            }
        }
        rule.onNodeWithText("回合之外 agent 自己又干了 2 次活（自行唤醒或自动保温缓存）").assertExists()
        rule.onNodeWithText("立即停止").performClick()
        rule.waitUntil(5_000) { rule.onAllNodesWithText("已停止：agent 进程已释放，预警解除").fetchSemanticsNodes().isNotEmpty() }
        assertEquals(listOf("InterruptSession"), synchronized(asked) { asked.toList() })
        assertEquals(0, rule.onAllNodesWithText("立即停止").fetchSemanticsNodes().size)
    }
}
