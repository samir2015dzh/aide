package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isPopup
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Question
import io.aide.android.api.QuestionItem
import io.aide.android.api.Session
import io.aide.android.api.SessionLater
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionSeen
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.PageFeedback
import io.aide.android.ui.SessionPage
import io.aide.android.ui.SessionsTab
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonObject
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
import java.time.Duration
import java.time.Instant
import java.util.Locale
import java.util.concurrent.CopyOnWriteArrayList

/**
 * 稍后再看 on Home and on a session's page, against a local core that keeps it as a machine does: put off from a row's
 * long press and from the page's ⋯, said with an undo; out of 需要你处理 and in its own group, with 现在就看; back in
 * 需要你处理 once due, over once opened; and an older machine's answer said.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
open class LaterUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = CopyOnWriteArrayList<Pair<String, JsonObject>>()
    @Volatile private var old = false
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private val now = Instant.now()
    /** In the pictures' names. */
    protected open val look = "light"

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = runCatching { ConnectClient.json.parseToJsonElement(request.body.readUtf8()).jsonObject }.getOrNull() ?: JsonObject(emptyMap())
                asked += method to body
                val json = { s: String -> MockResponse().setBody(s).setHeader("Content-Type", "application/json") }
                val was = world.value.sessions[body["sessionId"]?.jsonPrimitive?.content.orEmpty()] ?: return json("{}")
                val out = when (method) {
                    "SetSessionLater" -> {
                        if (old) return json("""{"code":"unimplemented","message":"method not found"}""").setResponseCode(501)
                        was.copy(later = body["until"]?.let { SessionLater(it.jsonPrimitive.content) })
                    }
                    "MarkSessionSeen" -> was.copy(seen = SessionSeen(turns = was.progress?.turnCount ?: 0), later = was.later?.takeIf { !it.due })
                    else -> return json("{}")
                }
                return json("{\"session\":${ConnectClient.json.encodeToString(Session.serializer(), out)}}")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        set("_foreground", true)
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
    }

    @After fun tearDown() {
        rule.mainClock.autoAdvance = false
        server.shutdown()
    }

    @Suppress("UNCHECKED_CAST")
    private fun <T> set(flow: String, value: T) {
        (AppModel::class.java.getDeclaredField(flow).apply { isAccessible = true }.get(model) as MutableStateFlow<T>).value = value
    }

    private fun s(id: String, title: String, status: String = SessionStatus.IDLE, ago: Long = 300, later: SessionLater? = null, progress: SessionProgress = SessionProgress(turnCount = 1), seen: Int = 1) = Session(
        sessionId = id, machineId = "m1", projectId = "demo", agent = "claude", title = title, createdBy = "owner", status = status,
        createdAt = now.minusSeconds(ago + 600).toString(), updatedAt = now.minusSeconds(ago).toString(), progress = progress, seen = SessionSeen(turns = seen), later = later,
    )
    private val asks = s("s-ask", "支付回调要不要重试", SessionStatus.WAITING_INPUT, progress = SessionProgress(pendingQuestion = Question(questionId = "q1", items = listOf(QuestionItem(id = "i", text = "失败后重试几次？")))))
    private val tonight = SessionLater(now.plus(Duration.ofDays(3)).toString())

    private fun worldOf(vararg sessions: Session) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "desk-1", online = true)),
        projects = listOf(Project("m1", "demo", name = "demo")), sessions = sessions.associateBy { it.sessionId }, watched = true,
    )

    private fun home() {
        rule.setContent { AideTheme { Scaffold(snackbarHost = { PageFeedback(model) }, containerColor = MaterialTheme.colorScheme.background) { Box(Modifier.fillMaxSize().padding(it)) { SessionsTab(model) {} } } } }
        rule.waitForIdle()
    }
    private fun shows(text: String) = rule.waitUntil(10_000) { rule.waitForIdle(); rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().isNotEmpty() }
    private fun toList(text: String) = rule.onNode(hasScrollToNodeAction()).performScrollToNode(hasText(text))
    private fun later(id: String) = world.value.sessions[id]?.later
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/later-$name-$look.png")
    private fun shotOfMenu(name: String) = rule.onNode(isPopup()).captureRoboImage("build/outputs/roborazzi/later-$name-$look.png")

    @Test fun putOffFromARowItLeavesWhatNeedsYouForItsOwnGroupAndTheUndoBringsItBack() {
        world.value = worldOf(asks, s("s-1", "整理发版说明"), s("s-2", "补登录页的测试", ago = 900))
        home()
        rule.onNodeWithText(asks.title).performTouchInput { longClick() }
        rule.onNodeWithText("稍后再看…").performClick()
        listOf("1 小时后", "明天早上 9 点", "下周一早上 9 点").forEach { rule.onNodeWithText(it).assertIsDisplayed() }
        shotOfMenu("times")
        rule.onNodeWithText("明天早上 9 点").performClick()
        shows("「支付回调要不要重试」先放一放，明天 09:00 回来")
        assertEquals("SetSessionLater", asked.last().first)
        assertEquals(emptyList<Session>(), world.value.asking)
        rule.onAllNodesWithText("需要你处理").assertCountEquals(1) // the tile; no section of it
        // Folded in its own group; opened, when it comes back and 现在就看.
        toList("稍后再看")
        rule.onAllNodesWithText(asks.title).assertCountEquals(0)
        rule.onNodeWithText("稍后再看").performClick()
        rule.onNodeWithText("明天 09:00 回来 · 你").assertIsDisplayed()
        rule.onNodeWithText("现在就看").assertIsDisplayed()
        shot("home")
        rule.onNodeWithText("撤销").performClick()
        rule.waitUntil(10_000) { rule.waitForIdle(); later(asks.sessionId) == null }
        assertEquals(setOf("sessionId"), asked.last().second.keys)
        rule.waitForIdle()
        rule.onAllNodesWithText("稍后再看").assertCountEquals(0)
        assertEquals(listOf(asks.sessionId), world.value.asking.map { it.sessionId })
    }

    @Test fun lookNowTakesItBackAndDueItIsInNeedsYou() {
        world.value = worldOf(s("s-off", "换掉旧的图标", later = tonight), s("s-due", "改登录页", later = SessionLater(now.minusSeconds(5).toString(), due = true)), s("s-1", "整理发版说明"))
        home()
        rule.onNodeWithText("到点了，该看了").assertIsDisplayed()
        shot("due")
        toList("稍后再看")
        rule.onNodeWithText("稍后再看").performClick()
        rule.onNodeWithText("现在就看").performClick()
        rule.waitUntil(10_000) { rule.waitForIdle(); later("s-off") == null }
        rule.onAllNodesWithText("稍后再看").assertCountEquals(0)
        assertEquals(listOf("s-due"), world.value.asking.map { it.sessionId })
    }

    @Test fun openedWhenDueItIsOverAndItsPagesMenuPutsItOffAgain() {
        world.value = worldOf(s("s-due", "改登录页", later = SessionLater(now.minusSeconds(5).toString(), due = true)))
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(model, "s-due", back = {}) } } }
        rule.waitUntil(10_000) { rule.waitForIdle(); later("s-due") == null }
        assertTrue(asked.any { (m, b) -> m == "MarkSessionSeen" && b["opened"].toString() == "true" })
        rule.onNodeWithContentDescription("更多操作").performClick()
        rule.onNodeWithText("稍后再看…").performClick()
        rule.onNodeWithText("1 小时后").performClick()
        shows("「改登录页」先放一放，")
        rule.onNodeWithText("撤销").assertIsDisplayed()
        shot("page")
        // Put off, the same menu takes it back.
        rule.onNodeWithContentDescription("更多操作").performClick()
        rule.onNodeWithText("现在就看").performClick()
        rule.waitUntil(10_000) { rule.waitForIdle(); later("s-due") == null }
    }

    @Test fun anOlderMachineIsSaidToNeedAnUpdate() {
        old = true
        world.value = worldOf(asks)
        home()
        rule.onNodeWithText(asks.title).performTouchInput { longClick() }
        rule.onNodeWithText("稍后再看…").performClick()
        rule.onNodeWithText("1 小时后").performClick()
        shows("对方的 Aide 版本较旧")
        assertEquals(listOf(asks.sessionId), world.value.asking.map { it.sessionId })
    }
}
