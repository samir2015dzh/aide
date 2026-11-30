package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.unit.dp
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
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotPage
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.SessionPage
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
 * 工单 #203, on a phone of the owner's width: an Antigravity conversation's reasoning effort is chosen in its composer —
 * the efforts its sessions' catalog gives the model (#197), the default model's too — and goes down with the new
 * conversation, read back from it; the project, model, effort and permission are icons, read out in full, each opening a
 * sheet of its choices in words with the current one ticked, all in one line beside the send button, the box above them
 * as wide as before. Through the app's own pages against a local core that keeps what it is told.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w360dp-h740dp-port-xxhdpi")
class ComposerControlsTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    /** What the core was asked, by method: the bodies, in order. */
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    private val carbon = AgentModel("gemini-4-carbon", efforts = listOf("low", "medium", "high"))
    private val sonnet = AgentModel("claude-sonnet-5-5")
    private val antigravity = AgentStatus(
        "antigravity", available = true, loggedIn = true, checkedAt = Instant.now().toString(), own = AgentDefaults(),
        modes = listOf(AgentMode("read-only"), AgentMode("workspace-write"), AgentMode("danger-full-access")),
        // None machine-wide: its models are its sessions' catalog (工单 #187 返修), each with its efforts (工单 #197).
        modelCatalogs = listOf(AgentModelCatalog(scope = "aide", source = "acp_session", state = "known", models = listOf(carbon, sonnet), defaultModel = "gemini-4-carbon", currentModel = "gemini-4-carbon", observedAtUnixMs = 1)),
    )

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        asked.clear()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += body }
                val out = when (method) {
                    // The session as the machine reads it back: the effort it set (工单 #197: model first, then its level).
                    "StartSession" -> {
                        val s = Json.parseToJsonElement(body).jsonObject["session"]!!.jsonObject
                        val effort = s["effort"]?.jsonPrimitive?.content.orEmpty()
                        """{"session":{"sessionId":"n1","machineId":"m1","projectId":"aide","agent":"antigravity","status":"SESSION_STATUS_RUNNING","createdBy":"owner","title":"跑一下","model":"gemini-4-carbon","effort":"$effort","createdAt":"${Instant.now()}","updatedAt":"${Instant.now()}"}}"""
                    }
                    else -> "{}"
                }
                return MockResponse().setBody(out).setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = world()
    }

    @After fun tearDown() = server.shutdown()

    private fun world(sessions: List<Session> = emptyList()) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "alexwork", online = true, version = "0.2.20", status = MachineStatus(platform = "windows/amd64", maxSessions = 4, version = "0.2.20", agents = listOf(antigravity)))),
        projects = listOf(Project("m1", "aide", name = "Aide")),
        sessions = sessions.associateBy { it.sessionId },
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

    private fun control(described: String) = rule.onNodeWithContentDescription(described, substring = true)
    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun tap(text: String) {
        rule.onNodeWithText(text).performClick()
        rule.waitForIdle()
    }

    private fun bot() = show { BotPage(model, "m:m1/antigravity", openSession = {}, edit = {}) {} }

    // A: the default model's efforts are offered (the screenshot had none), the one chosen goes down with the new
    // conversation, and the effort shown after is the one it read back.
    @Test fun antigravitysEffortIsChosenAndGoesDown() {
        bot()
        control("推理强度：默认强度").assertIsDisplayed().performClick()
        rule.waitForIdle()
        for (word in listOf("推理强度", "默认强度", "低", "中", "高")) assertTrue("「$word」in the sheet", count(word) > 0)
        tap("高")
        assertEquals("the sheet closes once chosen", 0, count("默认强度"))
        control("推理强度：高").assertIsDisplayed()

        rule.onNode(hasSetTextAction()).performTextReplacement("跑一下")
        rule.onNodeWithContentDescription("发送").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["StartSession"] != null } }
        val sent = Json.parseToJsonElement(synchronized(asked) { asked.getValue("StartSession").single() }).jsonObject["session"]!!.jsonObject
        assertEquals("antigravity", sent["agent"]?.jsonPrimitive?.content)
        assertEquals("high", sent["effort"]?.jsonPrimitive?.content)
        // Its own default model: none named, the agent's runs (gemini-4-carbon), at the effort chosen.
        assertEquals("", sent["model"]?.jsonPrimitive?.content.orEmpty())
        // The box goes on in it, its choices read back from it: the model it ran (the default before), the effort it set.
        rule.waitUntil(5_000) { rule.onAllNodesWithContentDescription("模型：gemini-4-carbon，", substring = true).fetchSemanticsNodes().isNotEmpty() }
        control("推理强度：高").assertIsDisplayed()
    }

    // The sheet's model list is its catalog's, the default naming the one it runs; another model keeps the effort where
    // it takes it, and one that takes none says why and where to choose.
    @Test fun aModelWithoutEffortsSaysSo() {
        bot()
        control("模型：默认 · gemini-4-carbon").assertIsDisplayed().performClick()
        rule.waitForIdle()
        assertTrue(count("默认 · gemini-4-carbon") > 0)
        assertTrue(count("claude-sonnet-5-5") > 0)
        tap("gemini-4-carbon")
        control("模型：gemini-4-carbon").assertIsDisplayed()
        control("推理强度：默认强度").performClick()
        rule.waitForIdle()
        tap("中")
        // The same model's efforts stay with it; another without any drops it, and says so.
        control("模型：gemini-4-carbon").performClick()
        rule.waitForIdle()
        tap("claude-sonnet-5-5")
        control("推理强度：跟随 Antigravity").assertIsDisplayed().performClick()
        rule.waitForIdle()
        assertTrue(count("所选模型不分推理强度：要调强度，先在「模型」里换一个分强度的模型") > 0)
    }

    // The permission: its presets in words, full access in the caution colour (a word and a dot, not a colour alone).
    @Test fun thePermissionIsAShieldWithItsPresets() {
        bot()
        control("权限：默认模式").assertIsDisplayed().performClick()
        rule.waitForIdle()
        for (word in listOf("权限", "默认模式", "仅可查看", "工作区内修改", "完全权限")) assertTrue("「$word」in the sheet", count(word) > 0)
        tap("完全权限")
        control("权限：完全权限").assertIsDisplayed()
        control("项目：Aide").assertIsDisplayed().performClick()
        rule.waitForIdle()
        assertTrue(count("Aide") > 0)
    }

    // The default names the permission it is, as the desktop's (工单 #180 C).
    @Test fun theDefaultPermissionNamesItsPreset() {
        world.value = world().let { w -> w.copy(machines = w.machines.map { m -> m.copy(status = m.status!!.copy(agents = listOf(antigravity.copy(own = AgentDefaults(mode = "workspace-write"))))) }) }
        bot()
        control("权限：默认 · 工作区内修改").assertIsDisplayed()
    }

    // B: at 360dp the four controls, the microphone and the send button share one line under the box, none pushed off,
    // and the box keeps the line's width.
    @Test fun oneLineOnANarrowPhone() {
        bot()
        control("推理强度：默认强度").performClick()
        rule.waitForIdle()
        tap("高")
        val controls = listOf("项目：", "模型：", "推理强度：", "权限：").map { control(it).assertIsDisplayed().getUnclippedBoundsInRoot() }
        val mic = rule.onNodeWithContentDescription("语音输入").getUnclippedBoundsInRoot()
        val send = rule.onNodeWithContentDescription("发送").getUnclippedBoundsInRoot()
        assertTrue("in order, apart", controls.zipWithNext().all { (x, y) -> x.right <= y.left })
        assertTrue("before the microphone: ${controls.last().right} ≤ ${mic.left}", controls.last().right <= mic.left)
        assertTrue("one line", (controls + mic + send).all { it.top < send.bottom && it.bottom > send.top })
        val field = rule.onNode(hasSetTextAction()).getUnclippedBoundsInRoot()
        assertTrue("the box keeps its width: ${field.right - field.left}", field.right - field.left >= 280.dp)
    }

    // Its conversation's page: the model is the same control; the effort it runs with, read back, shown and not chosen there.
    @Test fun aConversationShowsTheEffortItRuns() {
        val s = Session(sessionId = "s1", machineId = "m1", projectId = "aide", agent = "antigravity", status = SessionStatus.IDLE, createdBy = "owner", title = "跑一下", model = "gemini-4-carbon", effort = "high", createdAt = "2026-11-30T05:00:00Z", updatedAt = "2026-11-30T05:01:00Z")
        world.value = world(listOf(s))
        show { SessionPage(model, "s1", back = {}) }
        control("模型：gemini-4-carbon").assertIsDisplayed()
        control("推理强度：高").assertIsDisplayed().performClick()
        rule.waitForIdle()
        assertTrue(count("推理强度在开对话时选定：要换，到它的 agent 页开新对话时选") > 0)
    }
}
