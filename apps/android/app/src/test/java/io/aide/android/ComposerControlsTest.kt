package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentCapabilities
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
    @get:Rule val rule = createMainThreadComposeRule()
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
        // The session as the machine reads it back: the effort & mode it set (工单 #197, #218).
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += body }
                val out = when (method) {
                    "StartSession" -> {
                        val s = Json.parseToJsonElement(body).jsonObject["session"]!!.jsonObject
                        val ag = s["agent"]?.jsonPrimitive?.content ?: "antigravity"
                        val mdl = s["model"]?.jsonPrimitive?.content?.ifEmpty { if (ag == "deepseek") "deepseek-v4.1" else "gemini-4-carbon" } ?: "gemini-4-carbon"
                        val effort = s["effort"]?.jsonPrimitive?.content.orEmpty()
                        val mode = s["mode"]?.jsonPrimitive?.content.orEmpty()
                        """{"session":{"sessionId":"n1","machineId":"m1","projectId":"aide","agent":"$ag","status":"SESSION_STATUS_RUNNING","createdBy":"owner","title":"跑一下","model":"$mdl","effort":"$effort","mode":"$mode","createdAt":"${Instant.now()}","updatedAt":"${Instant.now()}"}}"""
                    }
                    "SetSessionModel" -> { // 工单 #296: the session as it now runs
                        val r = Json.parseToJsonElement(body).jsonObject
                        val mdl = r["model"]?.jsonPrimitive?.content.orEmpty().ifEmpty { "beta" }
                        val effort = r["effort"]?.jsonPrimitive?.content.orEmpty()
                        """{"session":{"sessionId":"q1","machineId":"m1","projectId":"aide","agent":"qwen","status":"SESSION_STATUS_IDLE","createdBy":"owner","title":"换模型","model":"$mdl","effort":"$effort","createdAt":"${Instant.now()}","updatedAt":"${Instant.now()}"}}"""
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

    private fun world(sessions: List<Session> = emptyList(), agents: List<AgentStatus> = listOf(antigravity)) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true, version = "0.2.20", status = MachineStatus(platform = "windows/amd64", maxSessions = 4, version = "0.2.20", agents = agents))),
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
        rule.onNodeWithText(text).performScrollTo().performClick()
        rule.waitForIdle()
    }

    private fun bot() = show { BotPage(model, "m:m1/antigravity", openSession = {}, edit = {}) {} }

    // A: the default model's efforts are offered (the screenshot had none), the one chosen goes down with the new
    // conversation, and the effort shown after is the one it read back.
    @Test fun antigravitysEffortIsChosenAndGoesDown() {
        bot()
        control("推理强度：默认强度").assertIsDisplayed().performClick()
        rule.waitForIdle()
        for (word in listOf("推理强度", "默认", "低", "中", "高")) assertTrue("「$word」in the sheet", count(word) > 0)
        tap("高")
        assertEquals("the sheet closes once chosen", 0, count("默认"))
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
        // No default workspace set: said so, never the list's first (工单 #230); one picked is named.
        control("项目：未设默认工作区：请选一个").assertIsDisplayed().performClick()
        rule.waitForIdle()
        tap("Aide")
        control("项目：Aide").assertIsDisplayed()
    }

    // The default names the permission it is, as the desktop's (工单 #180 C).
    @Test fun theDefaultPermissionNamesItsPreset() {
        world.value = world(agents = listOf(antigravity.copy(own = AgentDefaults(mode = "workspace-write"))))
        bot()
        control("权限：默认 · 工作区内修改").assertIsDisplayed()
    }

    // B: at 360dp the project, what it runs with, the microphone and the send button share one line under the box, none
    // pushed off, and the box keeps the line's width.
    @Test fun oneLineOnANarrowPhone() {
        bot()
        control("推理强度：默认强度").performClick()
        rule.waitForIdle()
        tap("高")
        val controls = listOf("项目：", "模型：").map { control(it).assertIsDisplayed().getUnclippedBoundsInRoot() }
        val mic = rule.onNodeWithContentDescription("语音输入").getUnclippedBoundsInRoot()
        val send = rule.onNodeWithContentDescription("发送").getUnclippedBoundsInRoot()
        assertTrue("in order, apart", controls.zipWithNext().all { (x, y) -> x.right <= y.left })
        // The microphone is drawn 32dp wide and answers taps 8dp beyond each side (工单 #288 #18): its drawn edge is what follows the controls.
        assertTrue("before the microphone: ${controls.last().right} ≤ ${mic.left + 8.dp}", controls.last().right <= mic.left + 8.dp)
        assertTrue("one line", (controls + mic + send).all { it.top < send.bottom && it.bottom > send.top })
        val field = rule.onNode(hasSetTextAction()).getUnclippedBoundsInRoot()
        assertTrue("the box keeps its width: ${field.right - field.left}", field.right - field.left >= 280.dp)
    }

    // 所有者 2026-12-30: with something written the microphone waits under +, so the line has only what is needed then.
    @Test fun theMicrophoneGoesUnderPlusOnceSomethingIsWritten() {
        bot()
        rule.onNodeWithContentDescription("语音输入").assertIsDisplayed()
        rule.onNode(hasSetTextAction()).performTextReplacement("跑一下")
        rule.waitForIdle()
        assertEquals(0, rule.onAllNodesWithContentDescription("语音输入").fetchSemanticsNodes().size)
        rule.onAllNodesWithContentDescription("更多").onLast().performClick()
        rule.waitForIdle()
        assertEquals(1, count("语音输入"))
    }

    // #218: SessionPage renders interactive Model, Effort, and Mode controls; Antigravity changes Mode in-place via SetSessionMode.
    @Test fun aConversationOffersEffortAndLiveModeControls() {
        val s = Session(sessionId = "s1", machineId = "m1", projectId = "aide", agent = "antigravity", status = SessionStatus.IDLE, createdBy = "owner", title = "跑一下", model = "gemini-4-carbon", effort = "high", mode = "read-only", createdAt = "2026-11-30T05:00:00Z", updatedAt = "2026-11-30T05:01:00Z")
        world.value = world(listOf(s))
        show { SessionPage(model, "s1", back = {}) }
        control("模型：gemini-4-carbon").assertIsDisplayed()
        control("推理强度：高").assertIsDisplayed()
        control("权限：仅可查看").assertIsDisplayed().performClick()
        rule.waitForIdle()
        tap("工作区内修改")
        rule.waitUntil(5_000) { synchronized(asked) { asked["SetSessionMode"] != null } }
        val modeReq = Json.parseToJsonElement(synchronized(asked) { asked.getValue("SetSessionMode").single() }).jsonObject
        assertEquals("s1", modeReq["sessionId"]?.jsonPrimitive?.content)
        assertEquals("workspace-write", modeReq["mode"]?.jsonPrimitive?.content)

        // Changing effort marks follow-on session ("将按新参数开启接续会话").
        control("推理强度：高").performClick()
        rule.waitForIdle()
        tap("低")
        assertTrue(count("将按新参数开启接续会话") > 0)
    }

    // 工单 #296: an ACP agent that switches models within a session changes its model, then its effort, in place — the
    // same session, no follow-on one — and the page reads back what it now runs; one that does not keeps the follow-on.
    @Test fun anAcpSessionSwitchesModelAndEffortInPlace() {
        val qwen = AgentStatus(
            "qwen", available = true, loggedIn = true, checkedAt = Instant.now().toString(), own = AgentDefaults(model = "alpha"), protocolVersion = 1,
            models = listOf(AgentModel("alpha"), AgentModel("beta", efforts = listOf("low", "high"))),
            capabilities = AgentCapabilities(selectModel = true, switchModelInSession = true),
        )
        val s = Session(sessionId = "q1", machineId = "m1", projectId = "aide", agent = "qwen", status = SessionStatus.IDLE, createdBy = "owner", title = "换模型", model = "alpha", createdAt = "2026-11-30T05:00:00Z", updatedAt = "2026-11-30T05:01:00Z")
        world.value = world(listOf(s), agents = listOf(qwen))
        show { SessionPage(model, "q1", back = {}) }
        control("模型：alpha").assertIsDisplayed().performClick()
        rule.waitForIdle()
        tap("beta")
        rule.waitUntil(5_000) { synchronized(asked) { asked["SetSessionModel"] != null } }
        val req = Json.parseToJsonElement(synchronized(asked) { asked.getValue("SetSessionModel").single() }).jsonObject
        assertEquals("q1", req["sessionId"]?.jsonPrimitive?.content)
        assertEquals("beta", req["model"]?.jsonPrimitive?.content)
        rule.waitUntil(5_000) { count("模型已改为 beta：下一轮起按它跑，仍在本会话") > 0 }
        control("模型：beta").assertIsDisplayed()
        assertEquals(0, count("将按新参数开启接续会话"))
        control("推理强度：").performClick()
        rule.waitForIdle()
        tap("高")
        rule.waitUntil(5_000) { synchronized(asked) { asked.getValue("SetSessionModel").size == 2 } }
        val effortReq = Json.parseToJsonElement(synchronized(asked) { asked.getValue("SetSessionModel").last() }).jsonObject
        assertEquals("", effortReq["model"]?.jsonPrimitive?.content.orEmpty())
        assertEquals("high", effortReq["effort"]?.jsonPrimitive?.content)
        // The chip reads the session the machine answers with and settles after the menu closes: wait for it.
        rule.waitUntil(5_000) { runCatching { control("推理强度：高").assertIsDisplayed() }.isSuccess }
        assertEquals(0, count("将按新参数开启接续会话"))
        assertTrue(synchronized(asked) { asked["StartSession"] == null })

        // Without the capability: the next message starts a follow-on session, as before.
        world.value = world(listOf(s), agents = listOf(qwen.copy(capabilities = AgentCapabilities(selectModel = true))))
        rule.waitForIdle()
        control("模型：alpha").assertIsDisplayed().performClick()
        rule.waitForIdle()
        tap("beta")
        assertTrue(count("将按新参数开启接续会话") > 0)
        assertEquals(2, synchronized(asked) { asked.getValue("SetSessionModel").size })
    }

    // #218: DSH SessionPage renders Model, Effort, and Permission controls; changing Effort/Permission starts a follow-on session and navigates to it.
    @Test fun dshSessionPageStartsFollowOnSessionWithChosenEffortAndMode() {
        val dshModel = AgentModel("deepseek-v4.1", efforts = listOf("low", "medium", "high"))
        val dshAgent = AgentStatus(
            "deepseek", available = true, loggedIn = true, checkedAt = Instant.now().toString(),
            own = AgentDefaults(model = "deepseek-v4.1", mode = "read-only"),
            models = listOf(dshModel),
            modes = listOf(AgentMode("read-only"), AgentMode("workspace-write"), AgentMode("danger-full-access")),
        )
        val s = Session(sessionId = "dsh1", machineId = "m1", projectId = "aide", agent = "deepseek", status = SessionStatus.IDLE, createdBy = "owner", title = "DSH 会话", model = "deepseek-v4.1", effort = "medium", mode = "read-only", createdAt = "2026-11-30T05:00:00Z", updatedAt = "2026-11-30T05:01:00Z")
        world.value = world(listOf(s), agents = listOf(dshAgent))
        var openedId by androidx.compose.runtime.mutableStateOf("dsh1")
        show {
            val curWorld by model.world.collectAsState()
            val activeId = if (openedId in curWorld.sessions) openedId else "dsh1"
            SessionPage(model, activeId, back = {}, open = { next ->
                // Simulate Watch reading back the newly started session into world.
                val created = Session(sessionId = next, machineId = "m1", projectId = "aide", agent = "deepseek", status = SessionStatus.IDLE, createdBy = "owner", title = "继续", model = "deepseek-v4.1", effort = "high", mode = "workspace-write", createdAt = "2026-11-30T05:02:00Z", updatedAt = "2026-11-30T05:02:00Z")
                world.value = world(listOf(s, created), agents = listOf(dshAgent))
                openedId = next
            })
        }
        control("模型：deepseek-v4.1").assertIsDisplayed()
        control("推理强度：中").assertIsDisplayed().performClick()
        rule.waitForIdle()
        tap("高")
        control("权限：仅可查看").assertIsDisplayed().performClick()
        rule.waitForIdle()
        tap("工作区内修改")
        assertTrue(count("将按新参数开启接续会话") > 0)

        rule.onNode(hasSetTextAction()).performTextReplacement("继续推进")
        rule.onNodeWithContentDescription("发送").performClick()
        rule.waitUntil(5_000) { openedId == "n1" }
        rule.waitForIdle()
        val sent = Json.parseToJsonElement(synchronized(asked) { asked.getValue("StartSession").single() }).jsonObject["session"]!!.jsonObject
        assertEquals("deepseek", sent["agent"]?.jsonPrimitive?.content)
        assertEquals("deepseek-v4.1", sent["model"]?.jsonPrimitive?.content)
        assertEquals("high", sent["effort"]?.jsonPrimitive?.content)
        assertEquals("workspace-write", sent["mode"]?.jsonPrimitive?.content)
        control("推理强度：高").assertIsDisplayed()
        control("权限：工作区内修改").assertIsDisplayed()
    }

    // #217: ComposerTelemetryBar shows Updated HH:MM, refreshes on tap via CheckAgents(onPurpose=true, agent=...), and keeps old reading visible on failure.
    @Test fun telemetryBarShowsTimestampAndRefreshesInPlace() {
        val withUsage = antigravity.copy(
            usage = io.aide.android.api.ClaudeUsage(
                windows = listOf(io.aide.android.api.UsageWindow(key = "five_hour", utilization = 42.0)),
                fetchedAt = "2026-11-30T09:35:00Z",
            ),
        )
        world.value = world(agents = listOf(withUsage))
        bot()
        val expectedClock = io.aide.android.ui.usageClock("2026-11-30T09:35:00Z")
        assertTrue(rule.onAllNodesWithText("更新于 $expectedClock", substring = true).fetchSemanticsNodes().isNotEmpty())
        rule.onNodeWithContentDescription("刷新套餐用量").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["CheckAgents"] != null } }
        val checkReq = Json.parseToJsonElement(synchronized(asked) { asked.getValue("CheckAgents").single() }).jsonObject
        assertEquals("m1", checkReq["machineId"]?.jsonPrimitive?.content)
        assertEquals("antigravity", checkReq["agent"]?.jsonPrimitive?.content)
        assertEquals("true", checkReq["onPurpose"]?.jsonPrimitive?.content)
        rule.waitUntil(5_000) {
            rule.onAllNodesWithText("已更新", substring = true).fetchSemanticsNodes().isNotEmpty()
        }

        // Now simulate a failed refresh while keeping stale quota reading visible.
        val staleFailed = antigravity.copy(
            usage = io.aide.android.api.ClaudeUsage(
                windows = listOf(io.aide.android.api.UsageWindow(key = "five_hour", utilization = 42.0)),
                fetchedAt = "2026-11-30T09:35:00Z",
                stale = true,
                detail = "rate limited by upstream",
            ),
        )
        world.value = world(agents = listOf(staleFailed))
        rule.waitForIdle()
        rule.onNodeWithContentDescription("刷新套餐用量").performClick()
        rule.waitUntil(5_000) {
            rule.onAllNodesWithText("刷新失败：rate limited by upstream", substring = true).fetchSemanticsNodes().isNotEmpty()
        }
        assertTrue(rule.onAllNodesWithContentDescription("5h 剩余 58%", substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(count("58%") > 0)
    }

    // #304: two rings and two numbers, outer the five hours and inner the fullest week, each what is left; read out in words.
    @Test fun telemetryBarShowsTwoRingsOfWhatIsLeft() {
        val withUsage = antigravity.copy(
            usage = io.aide.android.api.ClaudeUsage(
                windows = listOf(
                    io.aide.android.api.UsageWindow(key = "seven_day", utilization = 40.0),
                    io.aide.android.api.UsageWindow(key = "five_hour", utilization = 20.0),
                    io.aide.android.api.UsageWindow(key = "seven_day_opus", utilization = 64.0, exhaustsBeforeReset = true),
                ),
                fetchedAt = "2026-11-30T09:35:00Z",
            ),
        )
        world.value = world(agents = listOf(withUsage))
        bot()
        assertEquals(1, count("80% / 36%"))
        assertTrue(rule.onAllNodesWithContentDescription("5h 剩余 80%，7d opus 剩余 36%", substring = true).fetchSemanticsNodes().isNotEmpty())
        assertEquals(0, rule.onAllNodesWithText("剩余", substring = true).fetchSemanticsNodes().size)
    }
}
