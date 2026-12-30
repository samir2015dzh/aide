package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentStatus
import io.aide.android.api.ClaudeSession
import io.aide.android.api.ClaudeSessionEntry
import io.aide.android.api.DSHBridge
import io.aide.android.api.DSHModel
import io.aide.android.api.DSHModelOption
import io.aide.android.api.DSHPermissionOption
import io.aide.android.api.DSHQueuedMessage
import io.aide.android.api.DSHSession
import io.aide.android.api.DSHSessionEntry
import io.aide.android.api.DSHSessionOptionsResponse
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.api.SessionEvent
import io.aide.android.api.UserMessage
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ClaudeSessionPage
import io.aide.android.ui.Attachments
import io.aide.android.ui.DSHFilesNeed
import io.aide.android.ui.DSHJustSent
import io.aide.android.ui.DSHSessionPage
import io.aide.android.ui.Draft
import io.aide.android.ui.KeptAttachments
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.dshEffortFor
import io.aide.android.ui.dshFilesNeed
import io.aide.android.ui.dshJustSent
import io.aide.android.ui.dshModelChoices
import io.aide.android.ui.dshPickedModel
import io.aide.android.ui.dshPermissionOptions
import io.aide.android.ui.dshQueueNeed
import io.aide.android.ui.dshWaiting
import java.time.Instant
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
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

/**
 * End-to-end UI tests for Android DSH takeover (the message box, the takeover tag, model/permission sheets,
 * stop action) and native Claude session page alignment.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class DSHTakeoverUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private var dshState = "DSH_SESSION_STATE_RUNNING"
    private var bridge = RUNS
    private var queues = false
    private var queue = listOf<String>()
    /** Set: a message's answer waits for it. */
    private var sendHeld: CountDownLatch? = null
    private fun queued() = """{"running":${dshState == "DSH_SESSION_STATE_RUNNING"},"items":[${queue.joinToString(",")}]}"""

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        asked.clear()
        bridge = RUNS
        dshState = "DSH_SESSION_STATE_RUNNING"
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += body }
                val out = when (method) {
                    "ListDSHSessions" -> """{"bridges":[{"machineId":"m1","bridge":$bridge}]}"""
                    // Handed to DSH: at it from here on.
                    "InstallDSHBridge" -> { bridge = bridge.replace(SILENT, ""","install":{"state":"DSH_BRIDGE_INSTALL_STATE_RUNNING","sessionId":"s9"}"""); """{"sessionId":"s9"}""" }
                    "ReadDSHSession" -> """{"session":{"sessionId":"d1","title":"整理发版检查清单","cwd":"/repo/aide","state":"$dshState"},"events":[{"seq":"1","userMessage":{"text":"检查安卓构建脚本","from":"owner"}},{"seq":"2","agentMessage":{"text":"正在核对 `build.gradle.kts` 配置。"}}]}"""
                    "SetDSHTakeover" -> {
                        val on = Json.parseToJsonElement(body).jsonObject["on"]?.jsonPrimitive?.content == "true"
                        """{"session":{"sessionId":"d1","title":"整理发版检查清单","cwd":"/repo/aide","state":"$dshState","takeover":$on}}"""
                    }
                    "DSHSessionOptions" -> """{
                        "models":[
                            {"provider":"deepseek","providerName":"DeepSeek","model":"deepseek-v4","modelName":"DeepSeek V4","efforts":["low","high"]},
                            {"provider":"openrouter","providerName":"OpenRouter","model":"anthropic/claude-sonnet-4","modelName":"Sonnet 4"}
                        ],
                        "permissions":[
                            {"id":"read-only","name":"Read only","description":"仅可查看文件"},
                            {"id":"workspace-write","name":"Workspace write","description":"仅限工作区内修改"},
                            {"id":"danger-full-access","name":"Full access","description":"完全访问权限"}
                        ],
                        "currentModel":{"provider":"deepseek","model":"deepseek-v4","effort":""},
                        "currentPermission":"workspace-write"
                    }"""
                    "SendDSHMessage" -> {
                        sendHeld?.await(20, TimeUnit.SECONDS)
                        val sent = Json.parseToJsonElement(body).jsonObject
                        val id = sent.getValue("requestId").jsonPrimitive.content
                        val steer = sent["steer"]?.jsonPrimitive?.content == "true"
                        if (queues) queue = queue + """{"itemId":"q-${queue.size + 1}","text":${sent["text"]},"from":"owner","requestId":"$id","steering":$steer,"editable":true}"""
                        """{"requestId":"$id","steered":$steer}"""
                    }
                    "DSHSessionQueue" -> queued()
                    "UpdateDSHQueue" -> {
                        val ask = Json.parseToJsonElement(body).jsonObject
                        val at = queue.indexOfFirst { "\"${ask.getValue("itemId").jsonPrimitive.content}\"" in it }
                        if (at < 0) return MockResponse().setResponseCode(404).setHeader("Content-Type", "application/json").setBody("""{"code":"not_found","message":"taken"}""")
                        when (ask.getValue("action").jsonPrimitive.content) {
                            "DSH_QUEUE_ACTION_EDIT" -> queue = queue.toMutableList().also { q -> q[at] = q[at].replace(Regex(""""text":"[^"]*""""), """"text":${ask["text"]}""") }
                            "DSH_QUEUE_ACTION_SEND_NOW" -> queue = queue.toMutableList().also { q -> q[at] = q[at].replace(""""steering":false""", """"steering":true""") }
                            else -> queue = queue - queue[at]
                        }
                        queued()
                    }
                    "InterruptDSHSession" -> { if (queues) dshState = "DSH_SESSION_STATE_IDLE"; """{"interrupted":true}""" }
                    "ReadClaudeSession" -> """{"session":{"sessionId":"c1","title":"原生 Claude 会话","cwd":"/repo/aide","repo":"aide","model":"claude-sonnet-5-5","status":"completed"},"events":[{"seq":"1","userMessage":{"text":"总结今天的改动"}},{"seq":"2","agentMessage":{"text":"已完成桌面端与安卓端接管界面统一。"}}]}"""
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
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(
                Machine("m1", "workstation", online = true, status = MachineStatus(agents = listOf(AgentStatus("deepseek", available = true, loggedIn = true, dshBridge = DSHBridge("DSH_BRIDGE_STATE_RUNNING", "0.3.1", latestVersion = "0.3.1"))))),
                Machine("m2", "laptop", online = true, status = MachineStatus()),
            ),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            watched = true,
        )
    }

    @After fun tearDown() = server.shutdown()

    private fun show(content: @Composable () -> Unit) {
        rule.setContent {
            CompositionLocalProvider(LocalSessions provides emptyList()) {
                AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { content() } }
            }
        }
        rule.waitForIdle()
    }

    /** 工单 #307: an old plugin that never comes up: why, and installing it again, in the message area; then how that goes. */
    @Test fun aSilentPluginIsReinstalledFromTheSession() {
        bridge = """{"state":"DSH_BRIDGE_STATE_NOT_RUNNING","latestVersion":"0.7.0","installedVersion":"0.3.0"$SILENT}"""
        val entry = DSHSessionEntry("m1", "workstation", DSHSession("d1", "整理发版检查清单", cwd = "/repo/aide", state = "DSH_SESSION_STATE_IDLE", takeover = true))
        show { DSHSessionPage(model, entry) {} }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("重新安装／更新插件").fetchSemanticsNodes().isNotEmpty() }
        rule.onNodeWithText("DSH 的 Aide 插件 · 已安装，但没上线").assertExists()
        rule.onAllNodesWithText("配置备份都在那里", substring = true).assertCountEquals(0)
        rule.onNodeWithText("为什么").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("装的是 0.3.0，配套的是 0.7.0，可能太旧", substring = true).assertExists()
        rule.onNodeWithText("配置备份都在那里", substring = true).assertExists()
        rule.onNodeWithText("重新安装／更新插件").performClick()
        rule.waitUntil(5_000) { rule.onAllNodesWithText("DSH 正在安装…", substring = true).fetchSemanticsNodes().isNotEmpty() }
        assertTrue(synchronized(asked) { asked["InstallDSHBridge"]!!.single() }.contains("\"m1\""))
        rule.onAllNodesWithText("重新安装／更新插件").assertCountEquals(0)
    }

    /** The same from DSH's own page, where its word is 插件没上线, and its settings page, where the plugin has its row. */
    @Test fun aSilentPluginIsReinstalledFromDSHsPages() {
        val silent = DSHBridge("DSH_BRIDGE_STATE_NOT_RUNNING", latestVersion = "0.7.0", offline = "DSH_BRIDGE_OFFLINE_SILENT", installedVersion = "0.3.0")
        world.value = world.value.copy(machines = world.value.machines.map { m ->
            if (m.machineId != "m1") m else m.copy(status = MachineStatus(agents = listOf(AgentStatus("deepseek", available = true, loggedIn = true, checkedAt = Instant.now().toString(), dshBridge = silent))))
        })
        var settings by androidx.compose.runtime.mutableStateOf(false)
        show {
            if (settings) io.aide.android.ui.BotSettingsPage(model, "m:m1/deepseek", edit = {}) {}
            else io.aide.android.ui.BotPage(model, "m:m1/deepseek", {}, {}) {}
        }
        for (page in listOf(false, true)) {
            settings = page
            rule.waitForIdle()
            rule.onAllNodesWithText(if (page) "已安装，但没上线" else "插件没上线").onFirst().assertExists()
            // On DSH's page its why folds under the one line.
            if (!page) rule.onNodeWithText("为什么").performClick()
            rule.waitForIdle()
            rule.onAllNodesWithText("重启解决不了", substring = true).onFirst().assertExists()
            rule.onNodeWithText("重新安装／更新插件").performClick()
            rule.waitUntil(5_000) { synchronized(asked) { asked["InstallDSHBridge"].orEmpty().size } == if (page) 2 else 1 }
        }
    }

    /** 所有者 2026-12-22: Home lists it under 需要你处理, counted with it, on every machine filter it belongs to; the button opens DSH's page. */
    @Test fun aSilentPluginNeedsTheOwnerOnHome() {
        fun dsh(offline: String, pause: io.aide.android.api.AgentPause? = null) = MachineStatus(agents = listOf(AgentStatus("deepseek", available = true, loggedIn = true, pause = pause, dshBridge = DSHBridge("DSH_BRIDGE_STATE_NOT_RUNNING", latestVersion = "0.7.0", offline = offline, installedVersion = "0.3.0"))))
        val (m1, m2) = world.value.machines
        val silent = m1.copy(status = dsh("DSH_BRIDGE_OFFLINE_SILENT"))
        world.value = world.value.copy(machines = listOf(silent, m2))
        assertEquals(listOf("m1"), world.value.silentBridges.map { it.machineId })
        for (other in listOf(m1.copy(status = dsh("DSH_BRIDGE_OFFLINE_DSH_CLOSED")), m1.copy(status = dsh("DSH_BRIDGE_OFFLINE_RESTART")), m1.copy(status = dsh("DSH_BRIDGE_OFFLINE_SILENT", io.aide.android.api.AgentPause())), silent.copy(online = false)))
            assertEquals(emptyList<Machine>(), world.value.copy(machines = listOf(other, m2)).silentBridges)
        // Never a notification, not even as it comes about while the phone looks.
        val notices = io.aide.android.push.LiveNotices()
        notices.look(world.value.copy(machines = listOf(m1, m2)), Instant.now().minusSeconds(120))
        assertEquals(emptyList<Any>(), notices.look(world.value).show)
        var opened = ""
        show { io.aide.android.ui.SessionsTab(model, openBot = { opened = it }) {} }
        rule.onNodeWithText("workstation 上 DSH 的 Aide 插件没上线").assertExists()
        rule.onNodeWithText("装的是 0.3.0，配套的是 0.7.0，可能太旧", substring = true).assertExists()
        rule.onAllNodesWithText("需要你处理").assertCountEquals(2) // the tile and the section
        rule.onNodeWithText("去重新安装").performClick()
        assertEquals("m:m1/deepseek", opened)
    }

    private companion object {
        const val RUNS = """{"state":"DSH_BRIDGE_STATE_RUNNING","version":"0.3.1","latestVersion":"0.3.1"}"""
        const val QUEUES = """{"state":"DSH_BRIDGE_STATE_RUNNING","version":"0.10.0","latestVersion":"0.10.0","attachments":true,"queue":true}"""
        const val SILENT = ""","offline":"DSH_BRIDGE_OFFLINE_SILENT""""
    }

    @Test fun dshOptionHelpersFormatModelsWithSlashesAndLocalizedPermissions() {
        val opts = DSHSessionOptionsResponse(
            models = listOf(
                DSHModelOption("deepseek", "DeepSeek", "deepseek-v4", "DeepSeek V4", listOf("low", "high")),
                DSHModelOption("openrouter", "OpenRouter", "anthropic/claude-sonnet-4", "Sonnet 4"),
            ),
            permissions = listOf(
                DSHPermissionOption("read-only", "Read only"),
                DSHPermissionOption("workspace-write", "Workspace write"),
                DSHPermissionOption("danger-full-access", "Full access"),
            ),
            currentModel = DSHModel("deepseek", "deepseek-v4", ""),
            currentPermission = "workspace-write",
        )
        // 工单 #226: one row a model, provider first; its efforts for the effort control, never rows of their own.
        val models = dshModelChoices(opts)
        assertEquals(2, models.size)
        assertEquals("DeepSeek · DeepSeek V4", models[0].label)
        assertEquals(listOf("low", "high"), models[0].efforts)
        assertEquals("OpenRouter · Sonnet 4", models[1].label)
        assertEquals("anthropic/claude-sonnet-4", models[1].model)
        // Sent combined: nothing when it is what the session runs; the effort alone changed, the model it runs with it.
        assertEquals(null, dshPickedModel(models, opts.currentModel, "", ""))
        assertEquals(DSHModel("deepseek", "deepseek-v4", "high"), dshPickedModel(models, opts.currentModel, "", "high"))
        assertEquals(DSHModel("openrouter", "anthropic/claude-sonnet-4", ""), dshPickedModel(models, opts.currentModel, models[1].key, ""))
        // Another model keeps the effort where it takes it, else its default (every agent's rule).
        assertEquals("high", dshEffortFor(models[0], "high"))
        assertEquals("", dshEffortFor(models[1], "high"))

        val perms = dshPermissionOptions(opts)
        assertEquals(4, perms.size)
        assertEquals("当前 · 工作区内修改", perms[0].label)
        assertEquals("仅可查看", perms[1].label)
        assertEquals("完全权限", perms[3].label)
    }

    @Test fun dshTakeoverFlowSendsModelPermissionAndSupportsInterrupt() {
        val entry = DSHSessionEntry(
            machineId = "m1",
            machineName = "workstation",
            session = DSHSession(
                sessionId = "d1",
                title = "整理发版检查清单",
                cwd = "/repo/aide",
                state = "DSH_SESSION_STATE_RUNNING",
                lastActivityAt = Instant.now().toString(),
            ),
        )
        show { DSHSessionPage(model, entry) {} }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("检查安卓构建脚本").fetchSemanticsNodes().isNotEmpty() }

        // Starts read-only: one button, no box; cwd strip shown, MachineTag shown once in header.
        rule.onNodeWithText("只读").assertExists()
        rule.onAllNodes(hasSetTextAction()).assertCountEquals(0)
        assertTrue(rule.onAllNodesWithText("/repo/aide").fetchSemanticsNodes().isNotEmpty())
        assertEquals(1, rule.onAllNodesWithText("workstation").fetchSemanticsNodes().size)

        // Toggle Take Over -> confirmation dialog -> confirm.
        rule.onNodeWithText("接管这个会话").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("开启接管？").assertExists()
        rule.onNodeWithText("开启接管").performClick()
        rule.waitUntil(5_000) {
            rule.onAllNodesWithContentDescription("模型：", substring = true).fetchSemanticsNodes().isNotEmpty()
        }
        rule.onNodeWithText("接管中").assertExists()
        // Its state is in the title; the box has the way to stop it, and says where a message goes with this plugin.
        rule.onNodeWithText("运行中", substring = true).assertExists()
        rule.onNodeWithText("会话正在运行：这条消息会排到这一轮之后").assertExists()

        // The effort has its own control (工单 #226): the model's efforts, its default first.
        rule.onNodeWithContentDescription("推理强度：", substring = true).performClick()
        rule.waitForIdle()
        rule.onNodeWithText("高").performClick()
        rule.waitForIdle()

        // Pick a model with slash in ID via the ParamButton sheet: one row a model, no effort rows.
        rule.onNodeWithContentDescription("模型：", substring = true).performClick()
        rule.waitForIdle()
        assertEquals(0, rule.onAllNodesWithText("· 高", substring = true).fetchSemanticsNodes().size)
        assertEquals(0, rule.onAllNodesWithText("· 低", substring = true).fetchSemanticsNodes().size)
        rule.onNodeWithText("OpenRouter · Sonnet 4").performClick()
        rule.waitForIdle()

        // Pick Full access permission via the sheet of what it runs with.
        rule.onNodeWithContentDescription("权限：", substring = true).performClick()
        rule.waitForIdle()
        rule.onNodeWithText("完全权限").performClick()
        rule.waitForIdle()

        // Type and send via the unified Composer send button.
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("继续跑单测")
        rule.waitForIdle()
        rule.onNodeWithContentDescription("发送").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["SendDSHMessage"] != null } }

        val sent = Json.parseToJsonElement(synchronized(asked) { asked.getValue("SendDSHMessage").single() }).jsonObject
        assertEquals("继续跑单测", sent["text"]?.jsonPrimitive?.content)
        assertTrue(sent["requestId"]?.jsonPrimitive?.content.orEmpty().startsWith("aide-"))
        assertEquals("openrouter", sent["model"]?.jsonObject?.get("provider")?.jsonPrimitive?.content)
        assertEquals("anthropic/claude-sonnet-4", sent["model"]?.jsonObject?.get("model")?.jsonPrimitive?.content)
        // Sonnet 4 takes no effort: the one picked for DeepSeek V4 is not carried to it.
        assertEquals("", sent["model"]?.jsonObject?.get("effort")?.jsonPrimitive?.content.orEmpty())
        assertEquals("danger-full-access", sent["permission"]?.jsonPrimitive?.content)

        // Stop button inside Composer actions interrupts running session.
        stop()
        rule.waitUntil(5_000) { synchronized(asked) { asked["InterruptDSHSession"] != null } }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("已打断这一轮。").fetchSemanticsNodes().isNotEmpty() }
    }

    /** Stopped while a message is still on its way: its answer, coming last, does not hide that the turn was stopped. */
    @Test fun aStopIsNotHiddenByTheMessageBeforeIt() {
        val held = CountDownLatch(1).also { sendHeld = it }
        show { DSHSessionPage(model, takenOver()) {} }
        shows("检查安卓构建脚本")
        type("继续", "发送")
        rule.waitUntil(5_000) { synchronized(asked) { asked["SendDSHMessage"] != null } }
        stop()
        rule.waitUntil(5_000) { synchronized(asked) { asked["InterruptDSHSession"] != null } }
        val answered = System.nanoTime() + 1_000_000_000
        rule.waitUntil(5_000) { System.nanoTime() > answered }
        held.countDown()
        shows("已打断这一轮。")
    }

    /** 所有者 2026-12-30: the tag under the title ends the takeover, and the box goes with it. */
    @Test fun theTagUnderTheTitleStopsTakingOver() {
        dshState = "DSH_SESSION_STATE_IDLE"
        show { DSHSessionPage(model, takenOver()) {} }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("给 workstation 上的会话发消息").fetchSemanticsNodes().isNotEmpty() }
        rule.onNodeWithText("接管中").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("停止接管").performClick()
        shows("接管这个会话")
        rule.onAllNodes(hasSetTextAction()).assertCountEquals(0)
        assertTrue("true" !in synchronized(asked) { asked.getValue("SetDSHTakeover").single() })
    }

    private fun takenOver() = DSHSessionEntry("m1", "workstation", DSHSession("d1", "整理发版检查清单", cwd = "/repo/aide", state = "DSH_SESSION_STATE_IDLE", takeover = true))

    /** The bridge as m1's status has it. */
    private fun machineSays(b: DSHBridge) {
        val dsh = AgentStatus("deepseek", available = true, loggedIn = true, dshBridge = b)
        world.value = world.value.copy(machines = world.value.machines.map { if (it.machineId == "m1") it.copy(status = MachineStatus(agents = listOf(dsh))) else it })
    }

    /** A file kept in the box of the taken-over session's page (picking one needs another app): the page's own box finds it. */
    private fun attached(vararg drafts: Draft): Attachments {
        @Suppress("UNCHECKED_CAST")
        val kept = KeptAttachments::class.java.getDeclaredField("kept").apply { isAccessible = true }.get(KeptAttachments) as Map<String, Attachments>
        val box = kept.values.last()
        rule.runOnIdle { box.add(drafts.toList()) }
        rule.waitForIdle()
        return box
    }

    /** 工单 #315: a taken-over session's box takes files as any session's, and a message may be files alone. */
    @Test fun filesGoWithAMessageToATakenOverSession() {
        dshState = "DSH_SESSION_STATE_IDLE"
        bridge = """{"state":"DSH_BRIDGE_STATE_RUNNING","version":"0.8.0","latestVersion":"0.8.0","attachments":true}"""
        // As its machine's status has it too, which the page goes by until it has asked itself.
        machineSays(DSHBridge("DSH_BRIDGE_STATE_RUNNING", "0.8.0", latestVersion = "0.8.0", attachments = true))
        show { DSHSessionPage(model, takenOver()) {} }
        rule.waitUntil(5_000) { rule.onAllNodesWithContentDescription("更多").fetchSemanticsNodes().isNotEmpty() }
        rule.onAllNodesWithContentDescription("更多").onLast().performClick()
        rule.waitForIdle()
        rule.onNodeWithText("相册").assertExists()
        rule.onNodeWithText("文件").assertExists()

        val box = attached(Draft("notes.txt", "text/plain", "two".toByteArray()))
        rule.onNodeWithText("notes.txt").assertExists()
        rule.onNodeWithContentDescription("发送").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["SendDSHMessage"] != null } }
        val sent = Json.parseToJsonElement(synchronized(asked) { asked.getValue("SendDSHMessage").single() }).jsonObject
        val file = sent.getValue("attachments").jsonArray.single().jsonObject
        assertEquals("notes.txt", file["name"]?.jsonPrimitive?.content)
        assertEquals("text/plain", file["mediaType"]?.jsonPrimitive?.content)
        assertEquals("two", String(java.util.Base64.getDecoder().decode(file["data"]!!.jsonPrimitive.content)))
        rule.waitUntil(5_000) { box.files.isEmpty() }
    }

    /** A plugin too old to take files: said where one is asked for, and none is taken, so none is lost without a word; words still go. */
    @Test fun anOldPluginSaysItTakesNoFiles() {
        dshState = "DSH_SESSION_STATE_IDLE"
        bridge = """{"state":"DSH_BRIDGE_STATE_RUNNING","version":"0.7.0","latestVersion":"0.8.0","outdated":true}"""
        show { DSHSessionPage(model, takenOver()) {} }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("让 DSH 装好它").fetchSemanticsNodes().isNotEmpty() }
        rule.onAllNodesWithContentDescription("更多").onLast().performClick()
        rule.waitForIdle()
        rule.onNodeWithText("文件").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("插件版本过旧，发不了附件", substring = true).assertExists()
        assertTrue(attached(Draft("notes.txt", "text/plain", "two".toByteArray())).files.isEmpty())
        rule.onAllNodesWithText("notes.txt").assertCountEquals(0)

        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("继续")
        rule.waitForIdle()
        rule.onNodeWithContentDescription("发送").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["SendDSHMessage"] != null } }
    }

    /** The red square in the box; it lets a second tap of sending pass for a moment after the box empties. */
    private fun stop() {
        val at = System.nanoTime() + 800_000_000
        rule.waitUntil(5_000) { System.nanoTime() > at }
        rule.onNodeWithContentDescription("打断").performClick()
    }

    private fun type(words: String, send: String) {
        rule.onAllNodes(hasSetTextAction()).onLast().performTextReplacement(words)
        rule.waitForIdle()
        rule.onNodeWithContentDescription(send).performClick()
    }

    private fun shows(words: String, substring: Boolean = true) = rule.waitUntil(10_000) { rule.onAllNodesWithText(words, substring = substring).fetchSemanticsNodes().isNotEmpty() }
    private fun gone(words: String) = rule.waitUntil(10_000) { rule.onAllNodesWithText(words).fetchSemanticsNodes().isEmpty() }
    private fun changes(n: Int) = synchronized(asked) { asked["UpdateDSHQueue"].orEmpty() }.also { assertEquals(n, it.size) }.last().let { Json.parseToJsonElement(it).jsonObject }

    /** While a turn runs a message goes into it or waits, as chosen; what waits is shown, and changed, sent now or taken back from here. */
    @Test fun aMessageIsSteeredInOrQueuedAndWhatWaitsIsChanged() {
        queues = true
        bridge = QUEUES
        machineSays(DSHBridge("DSH_BRIDGE_STATE_RUNNING", "0.10.0", latestVersion = "0.10.0", attachments = true, queue = true))
        show { DSHSessionPage(model, takenOver().let { it.copy(session = it.session.copy(state = dshState)) }) {} }
        rule.waitUntil(5_000) { rule.onAllNodesWithContentDescription("打断").fetchSemanticsNodes().isNotEmpty() }
        rule.onAllNodesWithText("会话正在运行：这条消息会排到这一轮之后").assertCountEquals(0)

        // Into the turn, unless chosen otherwise.
        type("先别动数据库", "插话发送")
        shows("已插话 · DSH 走到下一步就会看到")
        rule.onNodeWithText("先别动数据库").assertExists()
        assertEquals("true", Json.parseToJsonElement(synchronized(asked) { asked.getValue("SendDSHMessage").last() }).jsonObject["steer"]?.jsonPrimitive?.content)
        // Already going there: only to be changed or taken back.
        rule.onAllNodesWithText("直接发送").assertCountEquals(0)

        rule.onAllNodes(hasSetTextAction()).onLast().performTextReplacement("跑完发个版")
        rule.waitForIdle()
        rule.onNodeWithContentDescription("这条消息怎么送：插话").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("排队").performClick()
        rule.waitForIdle()
        rule.onNodeWithContentDescription("排队发送").performClick()
        shows("排队中 · 下一轮发出")
        assertEquals(1, rule.onAllNodesWithText("跑完发个版").fetchSemanticsNodes().size)
        rule.onAllNodesWithText("修改").onLast().performClick()
        rule.waitForIdle()
        rule.onNodeWithContentDescription("消息").performTextReplacement("跑完先别发版")
        rule.onNodeWithText("保存").performClick()
        shows("跑完先别发版")
        gone("跑完发个版")
        changes(1).let {
            assertEquals("DSH_QUEUE_ACTION_EDIT", it["action"]?.jsonPrimitive?.content)
            assertEquals("跑完先别发版", it["text"]?.jsonPrimitive?.content)
        }

        // Stopped: what waits stays, and goes when the owner says so.
        stop()
        shows("等待中：现在没有在运行的一轮")
        rule.onAllNodesWithText("直接发送").onLast().performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["UpdateDSHQueue"]?.size == 2 } }
        assertEquals("DSH_QUEUE_ACTION_SEND_NOW", changes(2)["action"]?.jsonPrimitive?.content)

        rule.waitForIdle()
        rule.onAllNodesWithText("删除").onFirst().performClick()
        gone("先别动数据库")
        assertEquals("DSH_QUEUE_ACTION_REMOVE", changes(3)["action"]?.jsonPrimitive?.content)
    }

    /** A plugin too old for it: the message waits for the next turn, still shown until DSH has it, and what to update is said. */
    @Test fun anOldPluginOnlyQueuesAndSaysSo() {
        bridge = """{"state":"DSH_BRIDGE_STATE_RUNNING","version":"0.9.1","latestVersion":"0.10.0","attachments":true,"outdated":true}"""
        show { DSHSessionPage(model, takenOver().let { it.copy(session = it.session.copy(state = dshState)) }) {} }
        shows("要插话或修改排队的消息，得先更新插件")
        rule.onAllNodesWithContentDescription("插话发送").assertCountEquals(0)
        rule.onAllNodes(hasSetTextAction()).onLast().performTextReplacement("跑完发个版")
        rule.waitForIdle()
        rule.onNodeWithContentDescription("发送").performClick()
        shows("已交给 DSH")
        rule.onNodeWithText("跑完发个版").assertExists()
        assertTrue(synchronized(asked) { "DSHSessionQueue" !in asked })
    }

    /** What waits, and the message just sent: each shown once, until the transcript has it. */
    @Test fun eachMessageShowsOnce() {
        fun user(seq: Long, text: String, ids: List<String> = emptyList(), from: String = "owner") = SessionEvent(seq = seq, userMessage = UserMessage(text, from = from, clientMessageIds = ids))
        val just = DSHJustSent("aide-1", "继续", 0, steered = false, after = 5)
        val waits = listOf(DSHQueuedMessage("q1", "继续", requestId = "aide-1"))
        assertEquals(just, dshJustSent(listOf(user(3, "继续")), emptyList(), just))
        assertEquals(just.copy(inQueue = true), dshJustSent(emptyList(), waits, just))
        assertEquals(null, dshJustSent(emptyList(), emptyList(), just.copy(inQueue = true)))
        assertEquals(null, dshJustSent(listOf(user(6, "继续", listOf("aide-1"))), emptyList(), just))
        assertEquals(null, dshJustSent(listOf(user(6, "继续\n")), emptyList(), just))
        assertEquals(just, dshJustSent(listOf(user(6, "继续", from = "")), emptyList(), just))
        assertEquals(waits, dshWaiting(emptyList(), waits))
        assertEquals(emptyList<DSHQueuedMessage>(), dshWaiting(listOf(user(6, "继续", listOf("aide-1"))), waits))
    }

    /** What is too old to take files: the plugin where that machine's Aide brings one that does, else that Aide. */
    @Test fun whatMustBeUpdatedForFiles() {
        assertEquals(DSHFilesNeed.NONE, dshFilesNeed(DSHBridge(latestVersion = "0.8.0", attachments = true)))
        assertEquals(DSHFilesNeed.PLUGIN, dshFilesNeed(DSHBridge(latestVersion = "0.8.0")))
        assertEquals(DSHFilesNeed.PLUGIN, dshFilesNeed(DSHBridge(latestVersion = "1.0.0")))
        assertEquals(DSHFilesNeed.MACHINE, dshFilesNeed(DSHBridge(latestVersion = "0.7.0")))
        assertEquals(DSHFilesNeed.MACHINE, dshFilesNeed(DSHBridge()))
        assertEquals(DSHFilesNeed.NONE, dshQueueNeed(DSHBridge(latestVersion = "0.10.0", queue = true)))
        assertEquals(DSHFilesNeed.PLUGIN, dshQueueNeed(DSHBridge(latestVersion = "0.10.0")))
        assertEquals(DSHFilesNeed.MACHINE, dshQueueNeed(DSHBridge(latestVersion = "0.9.1")))
    }

    @Test fun claudeNativeSessionShowsHeaderModelMachineTagAndMetaStrip() {
        val entry = ClaudeSessionEntry(
            machineId = "m1",
            machineName = "workstation",
            session = ClaudeSession(
                sessionId = "c1",
                title = "原生 Claude 会话",
                cwd = "/repo/aide",
                repo = "aide",
                model = "claude-sonnet-5-5",
                status = "completed",
            ),
        )
        show { ClaudeSessionPage(model, entry) {} }
        rule.waitUntil(5_000) { rule.onAllNodesWithText("已完成桌面端与安卓端接管界面统一。").fetchSemanticsNodes().isNotEmpty() }
        assertTrue(rule.onAllNodesWithText("Sonnet 5.5", substring = true).fetchSemanticsNodes().isNotEmpty())
        // The strip under the bar (统一稿 B): the path, 只读 as its tag; the footer says where it can go on.
        assertTrue(rule.onAllNodes(hasText("/repo/aide") and hasText("只读")).fetchSemanticsNodes().isNotEmpty())
        assertTrue(rule.onAllNodesWithText("只读：在电脑上的 Claude 里继续").fetchSemanticsNodes().isNotEmpty())
        assertEquals(1, rule.onAllNodesWithText("workstation").fetchSemanticsNodes().size)
    }
}
