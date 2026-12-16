package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onRoot
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import kotlinx.coroutines.flow.MutableStateFlow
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
import io.aide.android.api.SessionStatus
import org.robolectric.annotation.GraphicsMode
import java.util.Locale

/**
 * 所有者 2026-12-16: 「安卓其他页面也看看有没有比桌面丑的」. The session page's other notes were loose lines where the
 * desktop has a shape: a workspace request was a line of tertiary text (the desktop: a card under its mail icon), a
 * question a filled block, and an agent stopping the session, a rollback or a cache warmup grey text at the edge (the
 * desktop: a grey pill in the middle). They are now as the desktop has them.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
open class SessionNotesUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()

    private val events = listOf(
        "{\"seq\":\"1\",\"userMessage\":{\"text\":\"把 ripgrep 装上再查\",\"from\":\"owner\"}}",
        "{\"seq\":\"2\",\"workspaceRequest\":{\"requestId\":\"w1\",\"kind\":\"tool\",\"status\":\"pending\",\"from\":\"agent\",\"item\":\"ripgrep\",\"note\":\"全仓搜索要用，装在工作区里即可。\"}}",
        "{\"seq\":\"3\",\"questionAsked\":{\"question\":{\"questionId\":\"q1\",\"items\":[{\"id\":\"i1\",\"text\":\"要连测试目录一起查吗？\"}]}}}",
        "{\"seq\":\"4\",\"questionResolved\":{\"questionId\":\"q1\",\"resolution\":\"QUESTION_RESOLUTION_ANSWERED\"}}",
        "{\"seq\":\"5\",\"rolledBack\":{\"turn\":1,\"lastTurn\":3}}",
        "{\"seq\":\"6\",\"cacheWarmup\":{\"auto\":true,\"hit\":true,\"usage\":{\"cacheReadTokens\":\"42000\"}}}",
        "{\"seq\":\"7\",\"agentControl\":{\"action\":\"interrupt\",\"by\":\"c1\",\"byName\":\"Muse\"}}",
    )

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

    private fun model(): AppModel {
        val s = Session(sessionId = "s1", machineId = "m1", projectId = "misc", agent = "deepseek", title = "任务：核查并修好上下文长度的显示", status = SessionStatus.RUNNING)
        val w = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true)),
            projects = listOf(Project("m1", "misc", name = "杂七杂八")),
            sessions = mapOf("s1" to s),
            watched = true,
        )
        val m = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(m, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>).value = w
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_foreground").apply { isAccessible = true }.get(m) as MutableStateFlow<Boolean>).value = true
        return m
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true, useUnmergedTree = true).fetchSemanticsNodes().size

    /** A picture of the page as it is, when pictures are recorded (-Pshots); nothing otherwise. */
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")

    private fun open() {
        val m = model()
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(m, "s1", back = {}) } } }
        rule.waitUntil(10_000) { count("代你停下了这个会话") > 0 }
    }

    @Test fun theNotesAreShapedAsTheDesktops() {
        open()
        assertEquals(1, count("工作区申请：工具 ripgrep"))
        assertEquals(1, count("待批 · 由这个任务的 Agent 提出"))
        assertEquals(1, count("全仓搜索要用"))
        assertEquals(1, count("Agent 提问"))
        assertEquals(1, count("要连测试目录一起查吗？"))
        assertEquals(1, count("已回答"))
        assertEquals(1, count("已回滚到第 1 轮"))
        assertEquals(1, count("自动缓存预热 · 命中"))
        assertEquals(1, count("你的 Agent Muse 代你停下了这个会话。"))
        shot("session-notes-light")
    }

    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi") fun inTheDark() {
        open()
        assertEquals(1, count("工作区申请：工具 ripgrep"))
        shot("session-notes-dark")
    }
}
