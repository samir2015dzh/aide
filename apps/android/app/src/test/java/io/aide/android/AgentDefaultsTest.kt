package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentDefaults
import io.aide.android.api.AgentMode
import io.aide.android.api.AgentModel
import io.aide.android.api.AgentModelCatalog
import io.aide.android.api.AgentStatus
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotPage
import io.aide.android.ui.BotSettingsPage
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.defaultRows
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.Instant
import java.util.Locale

/**
 * 工单 #220: an agent's settings on the phone set what its new conversations run with — its default model, reasoning
 * effort and mode, the same record the desktop's settings set on its machine — each row only for what the agent lets be
 * chosen, with the choices its conversations' controls have. Set here: the row says the new value and that it was saved
 * at once, a new conversation's model control starts on it, and Codex's speed (set on the desktop) is kept. Set on the
 * desktop: read back here. Through the app's own pages against a local core that keeps what it is told.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class AgentDefaultsTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    private val carbon = AgentModel("gemini-4-carbon", name = "Gemini 4 Carbon", efforts = listOf("low", "medium", "high"))
    private val neon = AgentModel("gemini-4-neon", name = "Gemini 4 Neon", efforts = listOf("low", "high"))
    private val antigravity = AgentStatus(
        "antigravity", available = true, loggedIn = true, checkedAt = Instant.now().toString(),
        own = AgentDefaults(model = "gemini-4-carbon", effort = "medium"),
        modes = listOf(AgentMode("read-only"), AgentMode("workspace-write"), AgentMode("danger-full-access")),
        modelCatalogs = listOf(AgentModelCatalog(scope = "aide", source = "acp_session", state = "known", models = listOf(carbon, neon), defaultModel = "gemini-4-carbon", observedAtUnixMs = 1)),
    )

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        asked.clear()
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
        world.value = world(listOf(antigravity))
    }

    @After fun tearDown() = server.shutdown()

    private fun world(agents: List<AgentStatus>) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.23", account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true, version = "0.2.23", status = MachineStatus(platform = "windows/amd64", maxSessions = 4, version = "0.2.23", agents = agents))),
        projects = listOf(Project("m1", "aide", name = "Aide")),
        watched = true,
    )

    private fun show(content: @Composable () -> Unit) {
        rule.setContent {
            CompositionLocalProvider(LocalSessions provides world.value.sessions.values) {
                AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { content() } }
            }
        }
        rule.waitForIdle()
    }

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun scrollTo(text: String) = rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText(text))
    private fun waitFor(text: String) = rule.waitUntil(5_000) { count(text) > 0 }
    private fun saved(): List<Map<String, String>> = synchronized(asked) { asked["SetAgentDefaults"].orEmpty().toList() }.map { b ->
        val o = Json.parseToJsonElement(b).jsonObject
        val d = o["defaults"]!!.jsonObject
        mapOf("machineId" to o["machineId"]!!.jsonPrimitive.content) + d.mapValues { it.value.jsonPrimitive.content }
    }

    @Test fun setHereShownAtOnceAndANewConversationStartsOnIt() {
        show { BotSettingsPage(model, "m:m1/antigravity", edit = {}) {} }
        scrollTo("默认值")
        assertEquals(1, count("默认值"))
        // Unset, each follows the agent's own, said so.
        rule.onNodeWithText("跟随 Antigravity（Gemini 4 Carbon）").assertExists()
        rule.onNodeWithText("跟随 Antigravity（中）").assertExists()
        rule.onNodeWithText("跟随 Antigravity").assertExists()

        // The model: the same choices as a conversation's (its sessions' catalog), picked in a sheet.
        rule.onNodeWithText("默认模型").performClick()
        rule.waitForIdle()
        rule.onAllNodesWithText("Gemini 4 Neon").onLast().performClick()
        waitFor("已保存：默认模型")
        rule.onNodeWithText("Gemini 4 Neon").assertExists()
        assertEquals(mapOf("machineId" to "m1", "agent" to "antigravity", "model" to "gemini-4-neon"), saved().last())

        // The effort: those of the model now its default.
        rule.onNodeWithText("默认强度").performClick()
        rule.waitForIdle()
        assertEquals("Neon takes low and high, not medium", 0, count("中"))
        rule.onAllNodesWithText("高").onLast().performClick()
        waitFor("已保存：默认强度")
        assertEquals(mapOf("machineId" to "m1", "agent" to "antigravity", "model" to "gemini-4-neon", "effort" to "high"), saved().last())
        scrollTo("默认强度")
        rule.onNodeWithText("高").assertExists()

        // The mode, the third.
        rule.onNodeWithText("默认模式").performClick()
        rule.waitForIdle()
        rule.onAllNodesWithText("工作区内修改").onLast().performClick()
        waitFor("已保存：默认模式")
        assertEquals("workspace-write", saved().last()["mode"])
        assertEquals(3, saved().size)
    }

    @Test fun aNewConversationStartsOnTheDefault() {
        world.value = world(listOf(antigravity.copy(defaults = AgentDefaults(agent = "antigravity", model = "gemini-4-neon", effort = "high"))))
        show { BotPage(model, "m:m1/antigravity", openSession = {}, edit = {}) {} }
        rule.onNodeWithContentDescription("模型：默认 · Gemini 4 Neon", substring = true).assertExists()
    }

    @Test fun setOnTheDesktopReadBackHere() {
        show { BotSettingsPage(model, "m:m1/antigravity", edit = {}) {} }
        scrollTo("默认值")
        rule.onNodeWithText("跟随 Antigravity（Gemini 4 Carbon）").assertExists()
        // The desktop sets it on the machine; the next status brings it.
        world.value = world(listOf(antigravity.copy(defaults = AgentDefaults(agent = "antigravity", model = "gemini-4-neon", effort = "low", mode = "read-only"))))
        rule.waitForIdle()
        scrollTo("默认模式")
        rule.onNodeWithText("Gemini 4 Neon").assertExists()
        rule.onNodeWithText("低").assertExists()
        assertEquals(0, count("跟随 Antigravity（Gemini 4 Carbon）"))
    }

    @Test fun codexsSpeedIsKept() {
        val codex = AgentStatus(
            "codex", available = true, loggedIn = true, checkedAt = Instant.now().toString(),
            models = listOf(AgentModel("gpt-6-astra", name = "GPT-6 Astra", efforts = listOf("low", "high"))),
            defaults = AgentDefaults(agent = "codex", effort = "low", speed = "AGENT_SPEED_FAST"),
        )
        world.value = world(listOf(codex))
        show { BotSettingsPage(model, "m:m1/codex", edit = {}) {} }
        scrollTo("默认强度")
        rule.onNodeWithText("默认强度").performClick()
        rule.waitForIdle()
        rule.onAllNodesWithText("高").onLast().performClick()
        waitFor("已保存：默认强度")
        assertEquals(mapOf("machineId" to "m1", "agent" to "codex", "effort" to "high", "speed" to "AGENT_SPEED_FAST"), saved().last())
    }

    @Test fun aRowOnlyForWhatTheAgentLetsBeChosen() {
        assertEquals(io.aide.android.ui.DefaultRows(model = true, effort = true, mode = true), defaultRows(antigravity))
        val modesOnly = AgentStatus("deepseek", modes = listOf(AgentMode("read-only")))
        assertEquals(io.aide.android.ui.DefaultRows(model = false, effort = false, mode = true), defaultRows(modesOnly))
        val noEfforts = AgentStatus("kimi", models = listOf(AgentModel("kimi-k2")))
        assertEquals(io.aide.android.ui.DefaultRows(model = true, effort = false, mode = false), defaultRows(noEfforts))
        // None of them: its 默认值 group has its default workspace alone (工单 #230), no model, effort or mode row.
        world.value = world(listOf(AgentStatus("gemini", available = true, loggedIn = true, checkedAt = Instant.now().toString())))
        show { BotSettingsPage(model, "m:m1/gemini", edit = {}) {} }
        scrollTo("从列表中隐藏…")
        assertEquals(1, count("默认值"))
        assertEquals(1, count("默认工作区"))
        assertEquals(0, count("默认模型"))
        assertEquals(0, count("默认模式"))
    }
}
