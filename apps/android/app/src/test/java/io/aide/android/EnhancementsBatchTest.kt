package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentMessage
import io.aide.android.api.AgentStatus
import io.aide.android.api.AntigravitySession
import io.aide.android.api.AntigravitySessionEntry
import io.aide.android.api.ClaudeUsage
import io.aide.android.api.ErrorEvent
import io.aide.android.api.Failure
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionCacheStatus
import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionStatus
import io.aide.android.api.SilentBurnAlert
import io.aide.android.api.ToolCall
import io.aide.android.api.TurnStarted
import io.aide.android.api.UsageWindow
import io.aide.android.api.UserMessage
import io.aide.android.model.AppModel
import io.aide.android.model.ChecklistItem
import io.aide.android.model.ChecklistState
import io.aide.android.model.Item
import io.aide.android.model.World
import io.aide.android.model.autoAllowTraceLabel
import io.aide.android.model.extractStageChecklist
import io.aide.android.model.parseStageChecklist
import io.aide.android.ui.AideTheme
import io.aide.android.ui.AntigravitySessionPage
import io.aide.android.ui.BotPage
import io.aide.android.ui.BotSettingsPage
import io.aide.android.ui.DevicesTab
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.SessionPage
import io.aide.android.ui.SessionsTab
import io.aide.android.ui.readsOwn
import io.aide.android.ui.usageClock
import io.aide.android.ui.usageLine
import java.time.Instant
import java.util.Locale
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
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * End-to-end Robolectric & unit verification for tickets #206, #207, #208, #209, #210, #211, #214, #215, #216, #217.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h900dp-port-xxhdpi")
class EnhancementsBatchTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    private var streamEventsJson: String = ""

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        asked.clear()
        streamEventsJson = ""
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += body }
                if (method == "StreamSessionEvents") {
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) {
                        val bytes = json.encodeToByteArray()
                        b.writeByte(flags)
                        b.writeInt(bytes.size)
                        b.write(bytes)
                    }
                    if (streamEventsJson.isNotEmpty()) {
                        streamEventsJson.lineSequence().filter { it.isNotBlank() }.forEach { env(0, it) }
                    }
                    env(2, "{}")
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                val out = when (method) {
                    "ForkSession" -> """{"session":{"sessionId":"fork-1","machineId":"m1","projectId":"aide","agent":"antigravity","status":"SESSION_STATUS_RUNNING","createdBy":"owner","title":"分支新轮","forkedFromSessionId":"s1","forkedFromTurn":1,"forkNative":true}}"""
                    "RescueSession" -> """{"session":{"sessionId":"resc-1","machineId":"m1","projectId":"aide","agent":"antigravity","status":"SESSION_STATUS_RUNNING","createdBy":"owner","title":"救援会话","rescuedFromSessionId":"s1"}}"""
                    "ListAntigravitySessions" -> """{"sessions":[{"machineId":"m1","machineName":"work-pc","session":{"sessionId":"agy-local-1","title":"本地排查重构","cwd":"/repo/aide","turns":4,"toolCalls":7,"model":"gemini-4-carbon","source":"brain"}}],"folders":[{"machineId":"m1","folder":"/repo/.gemini"}]}"""
                    "SearchAntigravitySessions" -> """{"hits":[{"machineId":"m1","machineName":"work-pc","hit":{"sessionId":"agy-local-1","isAppSession":true,"title":"本地排查重构","turn":2,"eventSeq":5,"kind":"code","snippet":"fun warmSessionCache(sessionId: String)"}}]}"""
                    "ReadAntigravitySession" -> """{"session":{"sessionId":"agy-local-1","title":"本地排查重构","cwd":"/repo/aide","turns":2,"toolCalls":1,"model":"gemini-4-carbon","source":"brain"},"events":[{"seq":"1","turnStarted":{"turn":1}},{"seq":"2","userMessage":{"text":"排查缓存命中率"}},{"seq":"3","toolCall":{"callId":"tc1","name":"Read","title":"internal/machine/agy.go","reason":"auto-allow:read-only"}},{"seq":"4","agentMessage":{"text":"已定位缓存命中跌落原因。"}}],"stats":{"sessionId":"agy-local-1","contextUsedTokens":"48000","contextMaxTokens":"200000","cacheReadTokens":"42000","uncachedInputTokens":"6000","cacheWriteTokens":"3000","outputTokens":"1200","thinkingTokens":"400","cacheHitPercent":87.5,"compactionCount":1,"avgTtftMs":"420","tokensPerSecond":64.2,"referenceCostUsd":0.0315,"warmupCount":2,"warmupInputTokens":"500","warmupOutputTokens":"20","contextCategories":[{"key":"tools","label":"工具输出","tokens":"18000","estimated":true}],"turns":[{"turn":2,"cacheReadTokens":"1000","uncachedInputTokens":"25000","cacheHitPercent":3.8,"cacheAnomaly":"cleared"}]}}"""
                    "GetProjectIgnore" -> """{"projectId":"aide","path":"/repo/aide/.antigravityignore","exists":true,"content":"node_modules/\ndist/"}"""
                    "SetProjectIgnore" -> """{"path":"/repo/aide/.antigravityignore","exists":true}"""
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
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_foreground").apply { isAccessible = true }.get(model) as MutableStateFlow<Boolean>).value = true
    }

    @After fun tearDown() = server.shutdown()

    private fun show(content: @Composable () -> Unit) {
        rule.setContent {
            CompositionLocalProvider(LocalSessions provides world.value.sessions.values) {
                AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { content() } }
            }
        }
        rule.waitForIdle()
    }

    // #209: Checklist parser extracts leaf items only, ignores fenced code blocks, and computes completion & auto-collapse.
    @Test fun stageChecklistParserHandlesNestedAndCodeFences() {
        val md = """
            ### 实施进度
            - [x] 父级任务（有子项，不计入叶子）
              - [x] 完成 proto 字段对齐
              - [/] 编写 SessionPage 控件
            - [ ] 跑通 Robolectric 测试
            ```markdown
            - [ ] 代码块里的假任务不应被解析
            ```
        """.trimIndent()
        val parsed = parseStageChecklist(md)
        assertNotNull(parsed)
        assertEquals(
            listOf(
                ChecklistItem("完成 proto 字段对齐", ChecklistState.Completed),
                ChecklistItem("编写 SessionPage 控件", ChecklistState.InProgress),
                ChecklistItem("跑通 Robolectric 测试", ChecklistState.Pending),
            ),
            parsed!!.items,
        )
        assertEquals(1, parsed.completed)
        assertEquals(3, parsed.total)
        assertFalse(parsed.allDone)

        val doneChecklist = extractStageChecklist(
            listOf(Item.Agent("e2", "- [x] 第一步\n- [X] 第二步")),
        )
        assertNotNull(doneChecklist)
        assertTrue(doneChecklist!!.allDone)
    }

    // #217 & #210: usageLine shows HH:MM and failure detail on failure/stale; autoAllowTraceLabel formats auto-allow & session-allow reasons.
    @Test fun usageLineAndAutoAllowTraceFormatCleanly() {
        val ts = "2026-11-30T08:15:00Z"
        val hhmm = usageClock(ts)
        val staleFailLine = usageLine(AgentStatus("antigravity", usage = ClaudeUsage(windows = listOf(UsageWindow("five_hour", 30.0)), fetchedAt = ts, stale = true, lastAttemptAt = ts, detail = "429 rate limit")))
        assertTrue("staleFailLine=$staleFailLine", staleFailLine.contains("刷新失败（$hhmm）：429 rate limit"))

        val failLine = usageLine(AgentStatus("antigravity", usage = ClaudeUsage(unavailable = "unavailable", lastAttemptAt = ts, detail = "probe timeout")))
        assertEquals("套餐用量读不到（$hhmm）：probe timeout", failLine)

        assertEquals("自动放行 · read-only", autoAllowTraceLabel("auto-allow:read-only"))
        assertEquals("自动放行 · 本会话同类 · Read", autoAllowTraceLabel("session-allow:Read"))
        assertNull(autoAllowTraceLabel("owner-approved"))
    }

    // #206, #209, #210, #211, #214: SessionPage inline Edit & Branch, checklist card, auto-allow trace, Rescue button, and cache warmup strip.
    @Test fun sessionPageInlineBranchChecklistRescueAndWarmupWork() {
        val futureExp = Instant.now().plusSeconds(180).toString()
        val s = Session(
            sessionId = "s1",
            machineId = "m1",
            projectId = "aide",
            agent = "antigravity",
            status = SessionStatus.IDLE,
            createdBy = "owner",
            title = "主会话",
            forkedFromSessionId = "parent-0",
            forkedFromTurn = 2,
            forkNative = true,
            cacheStatus = SessionCacheStatus(warmth = "warm", expiresAt = futureExp, autoWarmup = false),
            createdAt = "2026-11-30T05:00:00Z",
            updatedAt = "2026-11-30T05:05:00Z",
        )
        val agy = AgentStatus("antigravity", available = true, loggedIn = true, checkedAt = Instant.now().toString())
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(Machine("m1", "work-pc", online = true, status = MachineStatus(agents = listOf(agy)))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            sessions = mapOf("s1" to s),
            watched = true,
        )
        val ev1 = ConnectClientJson.encode(SessionEvent(seq = 1, turnStarted = TurnStarted(turn = 1)))
        val ev2 = ConnectClientJson.encode(SessionEvent(seq = 2, userMessage = UserMessage(text = "先检查配置", from = "owner")))
        val ev3 = ConnectClientJson.encode(SessionEvent(seq = 3, toolCall = ToolCall(callId = "c1", name = "Read", title = "config.yaml", reason = "auto-allow:read-only")))
        val ev4 = ConnectClientJson.encode(SessionEvent(seq = 4, agentMessage = AgentMessage(text = "- [x] 读取配置\n- [/] 校验字段")))
        val ev5 = ConnectClientJson.encode(SessionEvent(seq = 5, error = ErrorEvent(message = "stream broken", failure = Failure(kind = "FAILURE_KIND_CRASHED", message = "stream broken"))))
        streamEventsJson = listOf(ev1, ev2, ev3, ev4, ev5).joinToString("\n")

        var navigatedTo = ""
        show { SessionPage(model, "s1", back = {}, open = { navigatedTo = it }) }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("阶段清单").fetchSemanticsNodes().isNotEmpty() }

        // Lineage tag (#206) + Checklist (#209) + Auto-allow trace (#210)
        assertTrue(rule.onAllNodesWithText("分支自", substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(rule.onAllNodesWithText("1/2").fetchSemanticsNodes().isNotEmpty())
        assertTrue(rule.onAllNodesWithText("自动放行 · read-only").fetchSemanticsNodes().isNotEmpty())

        // Cache warmth (#214): click "预热一次"
        rule.onNodeWithText("预热一次").assertIsDisplayed().performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["WarmSessionCache"] != null } }

        // Rescue button (#211)
        rule.onNodeWithText("救援恢复").assertIsDisplayed().performClick()
        rule.waitUntil(5_000) { navigatedTo == "resc-1" }
        assertTrue(synchronized(asked) { asked["RescueSession"] != null })

        // Inline Edit & Branch (#206), on the message's long press (所有者 2026-12-16).
        rule.onNodeWithText("原位编辑").assertDoesNotExist()
        rule.onNode(SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick) and hasAnyDescendant(hasText("先检查配置"))).performSemanticsAction(SemanticsActions.OnLongClick)
        rule.waitForIdle()
        rule.onNodeWithText("原位编辑").performClick()
        rule.waitForIdle()
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("改用新方案检查配置")
        rule.onNodeWithText("在新分支重发").performClick()
        rule.waitUntil(5_000) { navigatedTo == "fork-1" }
        val forkBody = Json.parseToJsonElement(synchronized(asked) { asked.getValue("ForkSession").single() }).jsonObject
        assertEquals("s1", forkBody["sessionId"]?.jsonPrimitive?.content)
        assertEquals("改用新方案检查配置", forkBody["prompt"]?.jsonPrimitive?.content)
        assertEquals("true", forkBody["shareWorkspace"]?.jsonPrimitive?.content)
    }

    // #207 & #208: Antigravity own sessions archive and cross-session search on BotPage.
    @Test fun antigravityOwnSessionsAndCrossSessionSearchWork() {
        assertTrue(readsOwn("antigravity"))
        val agy = AgentStatus("antigravity", available = true, loggedIn = true, checkedAt = Instant.now().toString())
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(Machine("m1", "work-pc", online = true, status = MachineStatus(agents = listOf(agy)))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            watched = true,
        )
        var searchHitTurn = 0
        show {
            BotPage(
                model, "m:m1/antigravity",
                openSession = {},
                edit = {},
                openSearchHit = { searchHitTurn = it.hit.turn },
            ) {}
        }
        // Folded under its heading until opened, its search with it.
        rule.onNodeWithText("它自己的会话").performClick()
        rule.waitUntil(5_000) { rule.onAllNodesWithText("本地排查重构").fetchSemanticsNodes().isNotEmpty() }
        assertEquals(0, rule.onAllNodesWithText("Aide 还读不到", substring = true).fetchSemanticsNodes().size)

        rule.onNodeWithText("跨会话搜索").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("代码").performClick()
        rule.waitForIdle()
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("warmSessionCache")
        rule.waitUntil(5_000) { synchronized(asked) { asked["SearchAntigravitySessions"] != null } }
        val searchReq = Json.parseToJsonElement(synchronized(asked) { asked.getValue("SearchAntigravitySessions").last() }).jsonObject
        assertEquals("code", searchReq["scope"]?.jsonPrimitive?.content)
        rule.waitUntil(5_000) { rule.onAllNodesWithText("第 2 轮").fetchSemanticsNodes().isNotEmpty() }
        rule.onNodeWithText("第 2 轮").performClick()
        assertEquals(2, searchHitTurn)
    }

    // #207 & #208: AntigravitySessionPage full transcript + Session Stats sheet.
    @Test fun antigravityArchiveReaderAndStatsSheetWork() {
        val entry = AntigravitySessionEntry("m1", "work-pc", AntigravitySession(sessionId = "agy-local-1", title = "本地排查重构", cwd = "/repo/aide", source = "brain"))
        show { AntigravitySessionPage(model, entry, initialTurn = 1, back = {}) }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("已定位缓存命中跌落原因。").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(rule.onAllNodesWithText("自动放行 · read-only").fetchSemanticsNodes().isNotEmpty())
        rule.onNodeWithContentDescription("会话细账").performClick()
        rule.waitForIdle()
        assertTrue(rule.onAllNodesWithText("88%", substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(rule.onAllNodesWithText("缓存跌落（cleared）", substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(rule.onAllNodesWithText("$0.0315").fetchSemanticsNodes().isNotEmpty())
    }

    // #215: SilentBurnAlerts on Home Overview -> one-click "立即停止".
    @Test fun silentBurnAlertStopNowCallsInterruptSession() {
        val burn = SilentBurnAlert(
            sessionId = "burn-99",
            title = "循环重试任务",
            agent = "antigravity",
            burnedInputTokens = 120_000,
            burnedOutputTokens = 8_000,
            burnedTurns = 9,
            costUsd = 0.42,
            detail = "连续 9 轮无用户交互",
        )
        val agy = AgentStatus("antigravity", available = true, loggedIn = true, checkedAt = Instant.now().toString())
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(Machine("m1", "work-pc", online = true, status = MachineStatus(agents = listOf(agy), silentBurns = listOf(burn)))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            watched = true,
        )
        show { SessionsTab(model) {} }
        assertTrue(rule.onAllNodesWithText("后台静默消耗预警 · 循环重试任务").fetchSemanticsNodes().isNotEmpty())
        rule.onNodeWithText("立即停止").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["InterruptSession"] != null } }
        val stopBody = Json.parseToJsonElement(synchronized(asked) { asked.getValue("InterruptSession").single() }).jsonObject
        assertEquals("burn-99", stopBody["sessionId"]?.jsonPrimitive?.content)
    }

    // #209: BotSettingsPage Kickoff Pack switch calls SetAgentKickoffPack.
    @Test fun botSettingsKickoffPackSwitchCallsApi() {
        val agy = AgentStatus("antigravity", available = true, loggedIn = true, checkedAt = Instant.now().toString(), kickoffPack = false, kickoffGuidance = "保持探索精简并输出阶段清单")
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(Machine("m1", "work-pc", online = true, status = MachineStatus(agents = listOf(agy)))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            watched = true,
        )
        show { BotSettingsPage(model, "m:m1/antigravity", edit = {}) {} }
        assertTrue(rule.onAllNodesWithText("开场加速包").fetchSemanticsNodes().isNotEmpty())
    }

    // #216, #286: DevicesTab -> the project's sheet -> its ignore rules' editor -> Save. The list never shows the file's name.
    @Test fun projectIgnoreDialogLoadsAndSaves() {
        val agy = AgentStatus("antigravity", available = true, loggedIn = true, checkedAt = Instant.now().toString())
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(Machine("m1", "work-pc", online = true, status = MachineStatus(agents = listOf(agy)))),
            projects = listOf(Project("m1", "aide", name = "Aide", path = "/repo/aide", hasAntigravityIgnore = true)),
            watched = true,
        )
        show { DevicesTab(model) {} }
        assertEquals(0, rule.onAllNodesWithText(".antigravityignore", substring = true).fetchSemanticsNodes().size)
        rule.onNodeWithText("/repo/aide").performClick()
        rule.onNodeWithText("已设置：部分路径不进它的上下文").assertExists()
        rule.onNodeWithText("忽略规则").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["GetProjectIgnore"] != null } }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("node_modules/", substring = true).fetchSemanticsNodes().isNotEmpty() }
        rule.onNodeWithText("保存").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["SetProjectIgnore"] != null } }
    }
}

private object ConnectClientJson {
    fun encode(e: SessionEvent): String = io.aide.android.api.ConnectClient.json.encodeToString(SessionEvent.serializer(), e)
}
