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
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.aide.android.api.SessionStatus
import org.robolectric.annotation.GraphicsMode
import java.util.Locale

/**
 * 所有者 2026-12-16, on a DSH session's page: 「这个界面也挺丑的，桌面端不是挺好看的吗」. Its agent's calls, each named only
 * by their kind ("other"), read 「10 次工具调用 · other」; Muse's messages were a run of orange text after 「Muse →:」.
 * As the desktop has them now: a run of calls is one small chip saying what they did (「使用了 10 个工具」), opening to
 * each; another agent's message is a card under 「来自 Muse 的消息」 (one the session sent, 「发给 Muse 的消息」), its words
 * as the agent's own are shown.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
open class SessionMailUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()

    private val events = listOf("{\"seq\":\"1\",\"userMessage\":{\"text\":\"核查并修好上下文长度的显示\",\"from\":\"owner\"}}") +
        (1..10).map { "{\"seq\":\"${1 + it}\",\"toolCall\":{\"callId\":\"a$it\",\"kind\":\"other\"}}" } +
        "{\"seq\":\"20\",\"messageReceived\":{\"from\":\"c1\",\"fromName\":\"Muse\",\"text\":\"补充一条所有者本人刚确认的事实：设置里填的就是 1048576（1M）。\\n\\n1. 你回读到的配置文件里，该条目登记的上下文值到底是多少？\\n2. 查 DSH 向 Aide 报告会话上下文时用的是哪个值。\\n\\n其余约束不变：不自行重启 DSH。\"}}" +
        (1..4).map { "{\"seq\":\"${20 + it}\",\"toolCall\":{\"callId\":\"b$it\",\"kind\":\"${if (it % 2 == 0) "read" else "shell"}\"}}" } +
        "{\"seq\":\"30\",\"messageSent\":{\"to\":\"c1\",\"toName\":\"Muse\",\"text\":\"收到，先查报告链路，配置不动。\"}}"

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
        rule.waitUntil(10_000) { count("使用了 10 个工具") > 0 }
    }

    @Test fun anotherAgentsMessagesAreCardsAndARunOfCallsIsOneChip() {
        open()
        assertEquals(1, count("使用了 10 个工具"))
        assertEquals(1, count("运行了 2 条命令、读取了 2 个文件"))
        assertEquals(0, count("次工具调用"))
        assertEquals(0, count("other"))
        assertEquals(0, count("Muse →"))
        assertEquals(1, count("来自 Muse 的消息"))
        assertEquals(1, count("发给 Muse 的消息"))
        // The words as the agent's are: the list as a list, the paragraphs apart, nothing before them.
        assertEquals(1, count("补充一条所有者本人刚确认的事实"))
        assertEquals(1, count("你回读到的配置文件里"))
        shot("session-mail-light")
        // Opened, each call says what it did, the agent having named none of them.
        rule.onNodeWithText("使用了 10 个工具").performClick()
        rule.waitForIdle()
        assertEquals(10, count("使用了 1 个工具"))
        assertEquals(0, count("other"))
    }

    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi") fun inTheDark() {
        open()
        assertEquals(1, count("来自 Muse 的消息"))
        shot("session-mail-dark")
    }
}
