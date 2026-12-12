package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.Client
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import io.aide.android.ui.SessionRow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonArray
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
import org.robolectric.annotation.GraphicsMode
import java.util.Locale

/**
 * 工单 #277, as the desktop's receipts277 spec, on what a real core told the phone (e2e TestAndroidUnfinishedTurn,
 * unfinished277-recorded.json): an agent's session 点检工单 #18 whose turn ended saying its branch tasks still run,
 * started expecting a pull request, has 「未做完」 after its state in the lists, where a session whose work is done
 * has none; on its page, an orange tip says why and what to do; its settings have the receipt's card: delivered,
 * to the agent's connection under the name muse, the receipt of turn 1, unfinished.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
open class UnfinishedUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val doc = UnfinishedTest.recorded()

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                if (request.path.orEmpty().endsWith("StreamSessionEvents")) {
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    (doc["unfinishedEvents"] as JsonArray).forEach { env(0, it.toString()) }
                    env(2, "{}")
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
    }

    @After fun tearDown() = server.shutdown()

    private fun session(key: String) = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc[key]!!)

    private fun world(vararg sessions: Session) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = sessions.map { it.machineId }.distinct().map { Machine(machineId = it, machineName = "workstation", online = true) },
        projects = sessions.map { Project(it.machineId, it.projectId, name = it.projectId) }.distinct(),
        sessions = sessions.associateBy { it.sessionId },
        clients = sessions.map { it.createdBy }.distinct().map { Client(clientId = it, label = "bot") },
        watched = true,
    )

    private fun model(w: World): AppModel {
        val m = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(m, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>).value = w
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_foreground").apply { isAccessible = true }.get(m) as MutableStateFlow<Boolean>).value = true
        return m
    }

    private fun show(content: @Composable () -> Unit) {
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { content() } } }
        rule.waitForIdle()
    }

    private fun page(s: Session) {
        val m = model(world(s))
        show { SessionPage(m, s.sessionId, back = {}) }
        rule.waitUntil(10_000) { rule.onAllNodesWithText("开成对 PR", substring = true).fetchSemanticsNodes().size >= 2 }
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun shown(text: String) = assertEquals(text, true, count(text) > 0)
    private fun hidden(text: String) = assertEquals(text, 0, count(text))

    /** A picture of the page as it is, when pictures are recorded (-Pshots, shots/UnfinishedShots); nothing otherwise. */
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")

    @Test fun anUnfinishedSessionsRowHasItsChipAfterItsState() {
        val unfinished = session("unfinished")
        val done = session("done")
        val w = world(unfinished, done)
        show {
            Column {
                SessionRow(unfinished, w) {}
                // Its next turn running, it has none: its blue dot says it works.
                SessionRow(unfinished.copy(sessionId = "s-running", title = "又开始干的任务", status = SessionStatus.RUNNING), w) {}
                // Its work done, none either.
                SessionRow(done, w) {}
            }
        }
        assertEquals(1, count("未做完"))
        shown("点检工单 #18")
        shown("例行巡检")
        shot("277-android-row")
    }

    @Test fun itsPageSaysWhyAndWhatToDo() {
        val s = session("unfinished")
        page(s)
        shown("这一轮结束了，但活没干完")
        shown("它自己说还没做完：采集端与主系统两个分支任务还在跑")
        shown("约定要开 PR，分支 ${s.branch} 上没有")
        shown("要它接着做，就发一条消息。")
        shot("277-android-page")
    }

    @Test fun itsSettingsHaveTheReceiptsCard() {
        page(session("unfinished"))
        rule.onNodeWithContentDescription("会话设置").performClick()
        rule.waitUntil(10_000) { count("第 1 轮结束时的回执 · 未做完") > 0 }
        shown("回执")
        shown("bot · muse · 已送达")
        shot("277-android-receipt")
    }

    @Test fun aDoneSessionsPageHasNoTip() {
        val m = model(world(session("done")))
        show { SessionPage(m, session("done").sessionId, back = {}) }
        rule.waitForIdle()
        hidden("这一轮结束了")
    }
}
