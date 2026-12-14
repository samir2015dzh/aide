package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.hasSetTextAction
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentStatus
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.api.QuotaWarmup
import io.aide.android.api.QuotaWarmupRecord
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotSettingsPage
import io.aide.android.ui.dailyTimesOf
import io.aide.android.ui.quotaWarmupState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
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
import java.time.Instant
import java.util.Locale

/**
 * 工单 #222 on the phone: a coding agent's automatic quota warm-up on its settings page, beside its defaults (#220), as
 * the desktop's — turned on it warms at each reset unless told otherwise; its daily times kept; how it stands said
 * (waiting for a reading, stopped and why); and what it sent, each with its tokens and cost. Through the app's own page
 * against a local core that keeps what it is told.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class QuotaWarmupTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += request.body.readUtf8() }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
    }

    @After fun tearDown() = server.shutdown()

    private fun world(w: QuotaWarmup) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.24", account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true, version = "0.2.24", status = MachineStatus(platform = "windows/amd64", version = "0.2.24",
            agents = listOf(AgentStatus("claude", available = true, loggedIn = true, checkedAt = Instant.now().toString(), quotaWarmup = w))))),
        projects = listOf(Project("m1", "aide", name = "Aide")),
        watched = true,
    )

    private fun show(content: @Composable () -> Unit) {
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { content() } } }
        rule.waitForIdle()
    }

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun scrollTo(text: String) = rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText(text))
    private fun sent(): List<Map<String, Any>> = synchronized(asked) { asked["SetAgentQuotaWarmup"].orEmpty().toList() }.map { b ->
        val o = Json.parseToJsonElement(b).jsonObject
        o.mapValues { (k, v) -> if (k == "dailyTimes") v.jsonArray.map { it.jsonPrimitive.content } else v.jsonPrimitive.content }
    }

    @Test fun turnedOnAtEachResetThenItsTimes() {
        world.value = world(QuotaWarmup())
        show { BotSettingsPage(model, "m:m1/claude", edit = {}) {} }
        scrollTo("自动预热")
        assertEquals("off: none of its choices", 0, count("5 小时或每周额度刷新时"))
        rule.onAllNodes(isToggleable()).onFirst().performClick()
        rule.waitUntil(5_000) { count("已开启自动预热") > 0 }
        assertEquals(mapOf("machineId" to "m1", "agent" to "claude", "enabled" to "true", "onReset" to "true"), sent().last())
        // The machine says how it stands: no reading to go on yet.
        world.value = world(QuotaWarmup(enabled = true, onReset = true, state = "waiting_reading", reason = "no_reading"))
        rule.waitForIdle()
        scrollTo("每天这些时刻")
        rule.onNodeWithText("等读数：这台机器上还没有它的用量读数").assertExists()
        assertEquals("nothing to fold with no detail", 0, count("▸ 原始信息"))
        // Its daily times, saved sorted, each once.
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("13:00, 07:30, 13:00")
        rule.waitForIdle()
        rule.onNodeWithText("保存时刻").performClick()
        rule.waitUntil(5_000) { count("预热设置已保存") > 0 }
        val last = sent().last()
        assertEquals(listOf("07:30", "13:00"), last["dailyTimes"])
        assertEquals("true", last["onReset"])
    }

    @Test fun stoppedSaysWhyAndItsRecordsTheirCost() {
        val recs = listOf(
            QuotaWarmupRecord(at = "2026-12-01T09:01:00Z", trigger = "catch_up", windows = listOf("five_hour"), model = "haiku", inputTokens = 12, outputTokens = 3, costUsd = 0.0001, ok = true),
            QuotaWarmupRecord(at = "2026-12-01T14:01:00Z", trigger = "reset", windows = listOf("five_hour"), model = "haiku", ok = false, error = "Not logged in"),
        )
        world.value = world(QuotaWarmup(enabled = true, onReset = true, state = "stopped", detail = "stopped after 3 failed warm-ups in a row: Not logged in", records = recs.reversed()))
        show { BotSettingsPage(model, "m:m1/claude", edit = {}) {} }
        scrollTo("预热记录（2 条），共 $0.0001")
        rule.onNodeWithText("已停：stopped after 3 failed warm-ups in a row: Not logged in（关掉再打开可重新开始）").assertExists()
        assertEquals(1, rule.onAllNodes(hasText("睡眠后补发", substring = true).and(hasText("输入 12 / 输出 3 token", substring = true)).and(hasText("已开窗", substring = true))).fetchSemanticsNodes().size)
        assertEquals(1, rule.onAllNodes(hasText("失败：Not logged in", substring = true)).fetchSemanticsNodes().size)
    }

    // 工单 #278: waiting for a reading says why in words, that its daily times still go and when it reads again; what
    // the agent said, as it was, is folded under it.
    @Test fun waitingSaysWhyInWordsWithTheRawFolded() {
        world.value = world(QuotaWarmup(enabled = true, onReset = true, dailyTimes = listOf("09:00"), state = "waiting_reading",
            reason = "refresh_failed", detail = "antigravity /usage: not started", rereadAt = "2026-12-14T06:30:00Z"))
        show { BotSettingsPage(model, "m:m1/claude", edit = {}) {} }
        scrollTo("▸ 原始信息")
        assertEquals(1, rule.onAllNodes(hasText("等读数：上次刷新用量失败；每日定时照常发；", substring = true).and(hasText("再读一次", substring = true))).fetchSemanticsNodes().size)
        assertEquals("the raw words stay folded", 0, count("antigravity /usage: not started"))
        rule.onNodeWithText("▸ 原始信息").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("antigravity /usage: not started").assertExists()
    }

    @Test fun timesAndStatesInWords() {
        assertEquals(listOf("07:30", "13:00"), dailyTimesOf("13:00，07:30  13:00"))
        assertTrue(quotaWarmupState(QuotaWarmup()).isEmpty())
        assertEquals("正在预热…", quotaWarmupState(QuotaWarmup(enabled = true, state = "running")))
        assertEquals("等读数：手头的读数是 aided 重启前留下的，重启后还没重新读到", quotaWarmupState(QuotaWarmup(enabled = true, state = "waiting_reading", reason = "not_reread")))
        assertEquals("等读数：还没有新的用量读数", quotaWarmupState(QuotaWarmup(enabled = true, state = "waiting_reading", reason = "from_a_newer_machine")))
        assertTrue(quotaWarmupState(QuotaWarmup(enabled = true, state = "watching", nextResetAt = "2026-12-01T14:00:00Z")).startsWith("等下一个刷新点："))
    }
}
