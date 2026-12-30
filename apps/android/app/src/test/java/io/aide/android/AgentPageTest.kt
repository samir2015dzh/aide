package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentStatus
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.botConversations
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotPage
import io.aide.android.ui.conversationRows
import java.time.Instant
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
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
 * A coding agent's page says each thing once (所有者 2026-12-30「1234都可以」): one list of its conversations, the one the
 * next message goes to first; its state in the bar, in full behind a tap; its own sessions folded under their count.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h1200dp-port-xxhdpi")
class AgentPageTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private val now = Instant.now()
    private val opened = mutableListOf<String>()

    private fun s(id: String, title: String, min: Long, by: String = "owner", status: String = SessionStatus.IDLE, p: SessionProgress? = null) =
        Session(sessionId = id, machineId = "m1", projectId = "aide", agent = "claude", status = status, createdBy = by, title = title, progress = p,
            createdAt = now.minusSeconds(min * 60 + 60).toString(), updatedAt = now.minusSeconds(min * 60).toString())

    private fun show(vararg sessions: Session) {
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.42", account = "owner"),
            machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true, version = "0.2.42",
                status = MachineStatus(platform = "windows/amd64", version = "0.2.42", agents = listOf(AgentStatus("claude", available = true, loggedIn = true, version = "2.1.333", checkedAt = now.toString()))))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            sessions = sessions.associateBy { it.sessionId },
            watched = true,
        )
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { BotPage(model, "m:m1/claude", openSession = { opened += it }, edit = {}) {} } } }
        rule.waitForIdle()
    }

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest) = MockResponse().setHeader("Content-Type", "application/json").setBody(
                if (request.path.orEmpty().endsWith("ListClaudeSessions")) """{"sessions":[{"machineId":"m1","session":{"sessionId":"cs1","title":"桌面应用里的会话","status":"completed"}}]}""" else "{}",
            )
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String, substring: Boolean = false) = rule.onAllNodesWithText(text, substring = substring).fetchSemanticsNodes().size
    private fun top(text: String) = rule.onNodeWithText(text, substring = true).getUnclippedBoundsInRoot().top
    private fun menuOf(row: Int) { rule.onAllNodesWithContentDescription("更多操作")[row].performClick(); rule.waitForIdle() }

    @Test fun eachConversationOnceWithWhatItDoesNow() {
        show(
            s("a", "修安卓滑动掉帧", 2, status = SessionStatus.RUNNING, p = SessionProgress(currentTool = "Bash")),
            s("b", "内存审计第二步", 300, status = SessionStatus.CRASHED),
        )
        assertEquals(1, count("修安卓滑动掉帧", substring = true))
        assertEquals(1, count("内存审计第二步", substring = true))
        for (gone in listOf("任务动态", "正在聊", "最近对话", "当前展示")) assertEquals(gone, 0, count(gone, substring = true))
        assertTrue(count("正在运行 Bash · Aide · ", substring = true) == 1)
        assertTrue(count("已崩溃 · Aide · ", substring = true) == 1)
        // The one the next message goes to stands first, and says so.
        assertEquals(1, count("当前"))
        assertTrue(top("修安卓滑动掉帧") < top("内存审计第二步"))
        // A tap opens it, and a screen reader says so.
        val row = rule.onNodeWithText("内存审计第二步", substring = true)
        assertEquals("打开", row.fetchSemanticsNode().config.getOrNull(SemanticsActions.OnClick)?.label)
        row.performClick()
        assertEquals(listOf("b"), opened)
    }

    @Test fun theNextMessageIsSentElsewhereFromTheMenu() {
        show(s("a", "甲对话", 2), s("b", "乙对话", 300))
        menuOf(1)
        rule.onNodeWithText("下一条发到这里").performClick()
        rule.waitForIdle()
        assertTrue("the chosen one stands first", top("乙对话") < top("甲对话"))
        assertEquals("b", model.chosenConversation("m:m1/claude"))
        menuOf(0)
        assertEquals("the current one offers no choosing", 0, count("下一条发到这里"))
        rule.onNodeWithText("归档").assertIsDisplayed()
    }

    @Test fun aNewOneIsStartedFromTheHeading() {
        show(s("a", "甲对话", 2))
        rule.onNodeWithText("开启新对话").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("下一条消息会开始它", substring = true).assertIsDisplayed()
        assertEquals("new", model.chosenConversation("m:m1/claude"))
        assertEquals(1, count("当前"))
        assertEquals("nothing to start twice", 0, count("开启新对话"))
        assertTrue(top("下一条消息会开始它") < top("甲对话"))
    }

    @Test fun onlyWhatOthersHandedItIsATask() {
        show(s("a", "我的对话", 2), s("h", "派来的活", 3, by = "c1", status = SessionStatus.RUNNING), s("d", "派来的旧活", 90, by = "c1"))
        rule.onNodeWithText("任务动态").assertIsDisplayed()
        assertEquals(1, count("派来的活"))
        assertEquals("one done and seen is only under its fold", 0, count("派来的旧活"))
        assertEquals(1, count("我的对话", substring = true))
        assertTrue(top("派来的活") < top("我的对话"))
    }

    @Test fun oneThatNeedsYouShowsHoweverOld() {
        val many = (1..8).map { s("s$it", "第 $it 条", it.toLong()) } + s("late", "等你的旧对话", 900, status = SessionStatus.WAITING_INPUT)
        val convs = botConversations("m1", "claude", many)
        assertEquals(listOf("s1", "s2", "s3", "s4", "s5", "late"), conversationRows(convs, convs.open.first(), all = false).map { it.sessionId })
        assertEquals(listOf("s7") + (1..5).map { "s$it" }.take(4) + "late", conversationRows(convs, many[6], all = false).map { it.sessionId })
        assertEquals(9, conversationRows(convs, convs.open.first(), all = true).size)
        val archived = s("z", "归档的", 5, status = SessionStatus.ARCHIVED)
        assertEquals("an archived current one stands first too", listOf("z", "s1"), conversationRows(convs, archived, all = false).map { it.sessionId }.take(2))
    }

    @Test fun itsStateIsInTheBarAndInFullBehindATap() {
        show(s("a", "甲对话", 2))
        assertEquals(1, count("Claude Code"))
        rule.onNodeWithText("已登录 · 2.1.333").assertIsDisplayed()
        assertEquals(0, count("换头像"))
        rule.onNodeWithText("已登录 · 2.1.333").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("状态详情").assertIsDisplayed()
        rule.onNodeWithText("换头像").assertIsDisplayed()
    }

    @Test fun itsOwnSessionsFoldUnderTheirCount() {
        show(s("a", "甲对话", 2))
        rule.waitUntil(5_000) { count("1") > 0 }
        assertEquals("folded at first", 0, count("桌面应用里的会话"))
        rule.onNodeWithText("它自己的会话").performClick()
        rule.waitForIdle()
        rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText("桌面应用里的会话", substring = true))
        rule.onNodeWithText("桌面应用里的会话", substring = true).assertIsDisplayed()
        assertTrue("kept on this phone", model.ownShown("m:m1/claude"))
    }
}
