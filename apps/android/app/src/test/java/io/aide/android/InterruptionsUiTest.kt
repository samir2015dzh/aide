package io.aide.android

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.Client
import io.aide.android.api.ConnectClient
import io.aide.android.api.Failure
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Question
import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.PageFeedback
import io.aide.android.ui.SessionsTab
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.builtins.ListSerializer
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
import org.robolectric.annotation.GraphicsMode
import java.io.File
import java.time.Instant
import java.util.Locale

/**
 * 「未完成」 on Home (工单 #306), through the app's own page against a local core: the three interruptions the phone read
 * of real sessions (recorded by the Go e2e TestUnfinishedSessions306) with their true reasons; 继续 sends the message in
 * the same session once and the row leaves; one whose machine is offline says so in its row and stays; one the machine
 * resumes by itself says when, with no 继续; 忽略 is kept by the machine, with an undo.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
open class InterruptionsUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableListOf<Pair<String, String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private lateinit var broken: List<Session>
    private lateinit var offline: Session

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        val text = System.getenv("AIDE_ANDROID_UNFINISHED_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
            ?: InterruptionsUiTest::class.java.getResource("/unfinished306-recorded.json")!!.readText()
        val doc = ConnectClient.json.parseToJsonElement(text).jsonObject
        broken = ConnectClient.json.decodeFromJsonElement(ListSerializer(Session.serializer()), doc["broken"]!!)
        offline = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc["offline"]!!)
        assertTrue(ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc["dismissed"]!!).interruptionDismissed)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = runCatching { Json.parseToJsonElement(request.body.readUtf8()).jsonObject }.getOrNull()
                val id = body?.get("sessionId")?.jsonPrimitive?.content.orEmpty()
                synchronized(asked) { asked += method to body.toString() }
                val was = model.world.value.sessions[id]
                val json = { s: String -> MockResponse().setBody(s).setHeader("Content-Type", "application/json") }
                // As the core answers for a machine it can't reach (TestUnfinishedSessions306).
                if (id == offline.sessionId) return json("""{"code":"unavailable","message":"work-mac is unreachable: connect to m_abcdefghij0123456789abcd: e2e handshake: EOF"}""").setResponseCode(503)
                val out = when (method) {
                    "SendMessage" -> was?.copy(status = SessionStatus.RUNNING, progress = was.progress?.copy(lastFailure = null, lastEventSeq = was.progress!!.lastEventSeq + 1))
                    "SetInterruptionDismissed" -> was?.copy(interruptionDismissed = body?.get("dismissed")?.jsonPrimitive?.content == "true")
                    else -> null
                }
                return json(out?.let { "{\"session\":${Json.encodeToString(Session.serializer(), it)}}" } ?: "{}")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
    }

    @After fun tearDown() = server.shutdown()

    private fun worldOf(sessions: List<Session>) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = listOf(Machine(machineId = broken[0].machineId, machineName = "desk-1", online = true), Machine(machineId = offline.machineId, machineName = "work-mac", online = false, unreachable = "offline")),
        clients = listOf(Client(clientId = "c_muse", grantId = "g1", label = "Muse")),
        projects = listOf(Project(broken[0].machineId, "demo", name = "demo"), Project(offline.machineId, "billing", name = "billing")),
        sessions = sessions.associateBy { it.sessionId },
        watched = true,
    )

    private fun ago(min: Long) = Instant.now().minusSeconds(min * 60).toString()
    private fun s(id: String, title: String, min: Long, status: String = SessionStatus.IDLE, by: String = "owner", kind: String = "", resume: String = "") = Session(
        sessionId = id, machineId = broken[0].machineId, projectId = "demo", agent = "claude", status = status, createdBy = by, title = title, createdAt = ago(min + 30), updatedAt = ago(min),
        progress = SessionProgress(turnCount = 1, lastEventAt = ago(min), lastFailure = Failure(kind = "FAILURE_KIND_$kind", message = "raw").takeIf { kind.isNotEmpty() }), quotaResumeAt = resume,
    )

    private fun show(sessions: List<Session>) {
        world.value = worldOf(sessions)
        rule.setContent {
            AideTheme {
                Scaffold(Modifier.fillMaxSize(), snackbarHost = { PageFeedback(model) }, containerColor = MaterialTheme.colorScheme.background) { pad ->
                    Box(Modifier.padding(pad)) { SessionsTab(model) {} }
                }
            }
        }
        rule.waitForIdle()
    }

    private fun scrollTo(text: String): SemanticsNodeInteraction {
        rule.onNode(hasScrollToNodeAction()).performScrollToNode(hasText(text))
        rule.waitForIdle()
        return rule.onNodeWithText(text)
    }

    /** A picture of the page as it is, when pictures are recorded (-Pshots, shots/InterruptionsShots); nothing otherwise. */
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun calls(method: String) = synchronized(asked) { asked.filter { it.first == method }.map { it.second } }


    @Test fun theThreeInterruptionsAreListedWithWhyAndGoOnInTheirSession() {
        show(broken)
        scrollTo("写发布说明")
        for ((title, why) in listOf("改登录页" to "手动停止", "整理测试" to "进程退出", "写发布说明" to "额度用完")) {
            assertEquals(title, 1, count(title)) // said once: not under 需要你处理 or 最近 again
            assertEquals(why, 1, count(why))
        }
        assertEquals(0, rule.onAllNodesWithText("signal", substring = true).fetchSemanticsNodes().size)
        assertEquals(3, count("继续"))
        shot("306-android-listed")
        scrollTo("改登录页")
        rule.onAllNodesWithText("继续")[2].performScrollTo().performClick() // the oldest is the last: 改登录页's
        rule.waitUntil(5_000) { rule.waitForIdle(); count("未完成") == 1 && count("继续") == 2 && count("正在继续…") == 0 }
        val sent = calls("SendMessage").single()
        assertTrue(sent, "\"sessionId\":\"${broken[0].sessionId}\"" in sent && "继续刚才没做完的任务。" in sent && "continue-${broken[0].sessionId}-" in sent)
        assertEquals(SessionStatus.RUNNING, model.world.value.sessions[broken[0].sessionId]!!.status)
    }

    @Test fun oneOnAnOfflineMachineSaysSoInItsRowAndStays() {
        show(listOf(offline))
        scrollTo("对账脚本")
        rule.onNodeWithText("手动停止").assertIsDisplayed()
        rule.onNodeWithText("work-mac 现在连不上").assertExists()
        rule.onNodeWithText("继续").performClick()
        rule.waitUntil(5_000) { count("连不上 work-mac，这次没有做成，等它连上再试") == 1 }
        assertEquals(1, count("对账脚本"))
        assertEquals(1, count("继续"))
        shot("306-android-offline")
    }

    @Test fun oneTheMachineResumesByItselfSaysWhenAndAnAgentsIsItsAgentsToGoOnWith() {
        show(listOf(s("q", "等额度的", 5, kind = "QUOTA", resume = Instant.now().plusSeconds(3600).toString()), s("a", "派出去的", 9, by = "c_muse", kind = "NETWORK")))
        scrollTo("派出去的")
        assertEquals(1, rule.onAllNodesWithText("等待自动续跑（", substring = true).fetchSemanticsNodes().size)
        rule.onNodeWithText("由 Muse 派出，要它来接着做").assertExists()
        assertEquals(0, count("继续"))
        assertEquals(2, count("忽略"))
        shot("306-android-auto-resume")
    }

    @Test fun oneDismissedLeavesIsKeptByItsMachineAndComesBackUndone() {
        show(listOf(broken[2]))
        scrollTo("写发布说明")
        rule.onNodeWithText("忽略").performClick()
        rule.waitUntil(5_000) { count("未完成") == 0 }
        assertTrue(calls("SetInterruptionDismissed").single().contains("\"dismissed\":true"))
        rule.waitUntil(5_000) { count("撤销") == 1 }
        rule.onNodeWithText("撤销").performClick()
        rule.waitUntil(5_000) { count("未完成") == 1 }
        assertEquals(2, calls("SetInterruptionDismissed").size)
    }

    @Test fun manyShowThreeThenAllAndNoneShowsNothing() {
        val many = (1L..5L).map { s("f$it", "断了的 $it", it, kind = "NETWORK") }
        val asks = s("ask", "等你选方案", 1, SessionStatus.WAITING_INPUT).copy(progress = SessionProgress(turnCount = 1, pendingQuestion = Question(questionId = "q")))
        show(many + s("done", "写完了", 20) + asks)
        scrollTo("查看全部 5 个")
        assertEquals(0, count("断了的 4"))
        rule.onNodeWithText("查看全部 5 个").performClick()
        rule.waitForIdle()
        scrollTo("断了的 5").assertExists()
        world.value = worldOf(listOf(s("done", "写完了", 20)))
        rule.waitForIdle()
        assertEquals(0, count("未完成"))
    }
}
