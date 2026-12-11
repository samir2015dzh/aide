package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onRoot
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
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
 * 工单 #276, as the desktop's background276 spec, on what a real core told the phone (e2e TestAndroidBackgroundWork,
 * background276-recorded.json): a session waiting on work its agent left running in the background has 「后台 · 1」
 * after its state in the lists (Home's and a bot's, one row) and, on its page, a tip saying what still runs and what
 * happens then; once the work ended, the turn it began by itself is a divider in its conversation, saying what ended,
 * and the chip and the tip are gone; work stopped with its process is an orange card. Through the app's own pages,
 * its conversation streamed from a local core that answers with the recorded events.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
open class BackgroundWorkUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val doc = BackgroundWorkTest.recorded()
    private var events: List<String> = emptyList()

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                if (request.path.orEmpty().endsWith("StreamSessionEvents")) {
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    events.forEach { env(0, it) }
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

    /** The recorded events of key, those up to seq upTo (all when 0), as the core streams them. */
    private fun events(key: String, upTo: Long = 0) = (doc[key] as JsonArray).filter {
        upTo == 0L || ConnectClient.json.decodeFromJsonElement(SessionEvent.serializer(), it).seq <= upTo
    }.map { it.toString() }

    private fun world(vararg sessions: Session) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = sessions.map { it.machineId }.distinct().map { Machine(machineId = it, machineName = "workstation", online = true) },
        projects = sessions.map { Project(it.machineId, it.projectId, name = it.projectId) }.distinct(),
        sessions = sessions.associateBy { it.sessionId },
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

    /** The page of s, its conversation streamed from the recorded events; once waitFor shows. */
    private fun page(s: Session, eventsOf: List<String>, waitFor: String) {
        events = eventsOf
        val m = model(world(s))
        show { SessionPage(m, s.sessionId, back = {}) }
        rule.waitUntil(10_000) { rule.onAllNodesWithText(waitFor, substring = true).fetchSemanticsNodes().isNotEmpty() }
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun shown(text: String) = assertEquals(text, true, count(text) > 0)
    private fun hidden(text: String) = assertEquals(text, 0, count(text))

    /** A picture of the page as it is, when pictures are recorded (-Pshots, shots/BackgroundShots); nothing otherwise. */
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")

    @Test fun aWaitingSessionsRowHasItsChipAfterItsState() {
        val waiting = session("waiting")
        val w = world(waiting)
        show {
            Column {
                SessionRow(waiting, w) {}
                // Running, it has none: its blue dot says it works.
                SessionRow(waiting.copy(sessionId = "s-running", title = "另一个任务", status = SessionStatus.RUNNING), w) {}
                // Its work over, none either.
                SessionRow(session("woken").copy(sessionId = "s-done", title = "已经续跑完的任务"), w) {}
            }
        }
        assertEquals(1, count("后台 · 1"))
        shown("点检项目工单 #10")
        shot("276-android-row")
    }

    @Test fun itsPageSaysWhatStillRunsAndWhatHappensThen() {
        page(session("waiting"), events("wokenEvents", upTo = 8), waitFor = "set the check up")
        shown("后台还在跑：verify at 21:00")
        shown("跑完会话会自己接着做。这段时间进程保留，最长 2 小时。")
        hidden("自动续跑")
        shot("276-android-waiting")
    }

    @Test fun theTurnItBeganByItselfIsADividerAndTheTipIsGone() {
        page(session("woken"), events("wokenEvents"), waitFor = "woke: verify at 21:00")
        shown("后台任务结束，自动续跑 · 第 2 轮")
        shown("verify at 21:00 completed")
        hidden("后台还在跑")
        shot("276-android-woken")
    }

    @Test fun workStoppedWithItsProcessIsAnOrangeCard() {
        page(session("stoppedSession"), events("stoppedEvents"), waitFor = "watching it")
        shown("后台任务随进程停止，不会再唤醒会话")
        shown("watch the build · 进程已停止。要继续就发一条消息。")
        hidden("后台还在跑")
        shot("276-android-stopped")
    }
}
