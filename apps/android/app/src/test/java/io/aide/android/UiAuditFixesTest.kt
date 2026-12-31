package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentMode
import io.aide.android.api.AgentModel
import io.aide.android.api.AgentStatus
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Persona
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BarButton
import io.aide.android.ui.BotPage
import io.aide.android.ui.ContactEditPage
import io.aide.android.ui.DevicesTab
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.NavBar
import io.aide.android.ui.NewRoomPage
import io.aide.android.ui.PlainButton
import io.aide.android.ui.RoomPage
import io.aide.android.ui.SessionPage
import io.aide.android.ui.SessionsTab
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
import org.robolectric.annotation.GraphicsMode

/**
 * End-to-end UI tests for Android UI audit fixes (Items 5–7):
 * - Item 5: MachineFilter archived exclusion + empty filtered state; DevicesTab machine filter + collapsible projects
 * - Item 6: NavBar asymmetric fallback avoiding title crush on 360dp; compact 2-line SessionPage header
 * - Item 7: ContactEditPage compact pickers, resolved titles & delete confirmation; RoomPage roundtable row;
 *           NewRoomPage machine grouping & >4 project sheet; BotPage conversation folding & overflow menu + ProjectControl name
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w360dp-h800dp-port-xxhdpi")
class UiAuditFixesTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    private val now = Instant.now()
    private fun ago(min: Long) = now.minusSeconds(min * 60).toString()

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        asked.clear()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += body }
                val out = when (method) {
                    "DeletePersona" -> "{}"
                    "ListPersonas" -> """{"personas":[]}"""
                    "CheckRoomMembers" -> """{"checks":[{"botKey":"m:m1/claude"}]}"""
                    "ListRoomMessages" -> """{
                        "room":{
                            "roomId":"r1","name":"架构讨论","hostMachineId":"m1",
                            "mode":"ROOM_MODE_ROUNDTABLE","maxRounds":6,"round":1,
                            "members":[{"botKey":"m:m1/claude","name":"Claude Code","agent":"claude","projectId":"p1"}]
                        },
                        "messages":[]
                    }"""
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

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun scrollTo(text: String) {
        rule.onAllNodes(hasScrollAction().and(SemanticsMatcher.keyIsDefined(SemanticsProperties.VerticalScrollAxisRange)))
            .onFirst()
            .performScrollToNode(hasText(text))
        rule.waitForIdle()
    }

    @Test fun machineFilterExcludesArchivedAndShowsFilteredEmptyState() {
        val sessions = listOf(
            Session(sessionId = "s1", machineId = "m1", projectId = "p1", agent = "claude", status = SessionStatus.RUNNING, createdBy = "owner", title = "活跃任务一", createdAt = ago(10), updatedAt = ago(1)),
            Session(sessionId = "s2", machineId = "m1", projectId = "p1", agent = "claude", status = SessionStatus.IDLE, createdBy = "owner", title = "活跃任务二", createdAt = ago(20), updatedAt = ago(5)),
            Session(sessionId = "s3", machineId = "m1", projectId = "p1", agent = "claude", status = SessionStatus.ARCHIVED, createdBy = "owner", title = "已归档旧任务一", createdAt = ago(100), updatedAt = ago(90)),
            Session(sessionId = "s4", machineId = "m1", projectId = "p1", agent = "claude", status = SessionStatus.ARCHIVED, createdBy = "owner", title = "已归档旧任务二", createdAt = ago(120), updatedAt = ago(110)),
            Session(sessionId = "s5", machineId = "m3", projectId = "p3", agent = "claude", status = SessionStatus.IDLE, createdBy = "owner", title = "构建机任务", createdAt = ago(15), updatedAt = ago(2)),
        )
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(
                Machine("m1", "workstation", online = true, status = MachineStatus()),
                Machine("m2", "macbook-studio", online = true, status = MachineStatus()),
                Machine("m3", "linux-builder", online = true, status = MachineStatus()),
            ),
            projects = listOf(Project("m1", "p1", name = "Aide"), Project("m3", "p3", name = "Builder")),
            sessions = sessions.associateBy { it.sessionId },
            watched = true,
        )

        show { SessionsTab(model) {} }

        // Archived sessions must not inflate "全部" (3 active, not 5) or "workstation" (2 active, not 4).
        rule.onNodeWithText("全部  3").assertIsDisplayed()
        assertEquals(0, count("全部  5"))
        assertEquals(0, count("workstation  4"))
        rule.onNodeWithText("workstation  2").performScrollTo().assertIsDisplayed()

        // Selecting a machine with 0 active sessions shows the filtered empty state.
        rule.onNodeWithText("macbook-studio  0").performScrollTo().performClick()
        rule.waitForIdle()
        scrollTo("这台机器还没有进行中或最近的会话。")
        rule.onNodeWithText("这台机器还没有进行中或最近的会话。").assertIsDisplayed()

        // Returning to "全部" restores sessions.
        rule.onNodeWithText("全部  3").performScrollTo().performClick()
        rule.waitForIdle()
        assertTrue(count("活跃任务一") > 0)
    }

    @Test fun devicesTabFiltersMachinesAndFoldsProjectsOverThree() {
        val m1Projects = (1..5).map { i -> Project("m1", "p$i", name = "核心项目 $i", path = "/repo/core-$i") }
        val m2Projects = listOf(Project("m2", "lp1", name = "笔记本专属项目", path = "/Users/me/laptop"))
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(
                Machine("m1", "workstation", online = true, status = MachineStatus(agents = listOf(AgentStatus("claude", available = true, loggedIn = true)))),
                Machine("m2", "laptop", online = true, status = MachineStatus(agents = listOf(AgentStatus("codex", available = true, loggedIn = true)))),
            ),
            projects = m1Projects + m2Projects,
            watched = true,
        )

        show { DevicesTab(model) {} }

        // Multi-machine filter capsules exist at the top of Machines tab.
        rule.onNodeWithText("全部  2").assertIsDisplayed()
        rule.onNodeWithText("workstation  1").assertIsDisplayed()
        rule.onNodeWithText("laptop  1").assertIsDisplayed()

        // Scroll to m1's project block: heading includes total count and >3 projects folds to 2 + toggle.
        val projects = hasText("项目") and hasText("5") // its heading: the name and a count badge
        rule.onAllNodes(hasScrollAction().and(SemanticsMatcher.keyIsDefined(SemanticsProperties.VerticalScrollAxisRange))).onFirst().performScrollToNode(projects)
        rule.onNode(projects).assertIsDisplayed()
        scrollTo("核心项目 2")
        rule.onNodeWithText("核心项目 1").assertIsDisplayed()
        rule.onNodeWithText("核心项目 2").assertIsDisplayed()
        assertEquals(0, count("核心项目 5"))

        // Expanding reveals all 5 projects.
        rule.onNodeWithText("展开全部").performClick()
        rule.waitForIdle()
        scrollTo("核心项目 5")
        rule.onNodeWithText("核心项目 5").assertIsDisplayed()
        scrollTo("收起")
        rule.onNodeWithText("收起").assertIsDisplayed()

        // Filtering to laptop shows laptop's project and hides workstation's.
        rule.onNodeWithText("laptop  1").performClick()
        rule.waitForIdle()
        scrollTo("笔记本专属项目")
        rule.onNodeWithText("笔记本专属项目").assertIsDisplayed()
        assertEquals(0, rule.onAllNodes(projects).fetchSemanticsNodes().size)
    }

    @Test fun navBarAvoidsTitleCrushOnNarrowPhone() {
        val longTitle = "修复多机任务列表里的标题截断问题"
        show {
            NavBar(
                back = {},
                actions = {
                    BarButton({}) { Text("列") }
                    PlainButton({}) { Text("中断") }
                    BarButton({}) { Text("设") }
                },
            ) {
                Text(longTitle, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        val titleBounds = rule.onNodeWithText(longTitle).getUnclippedBoundsInRoot()
        val titleWidth = titleBounds.right - titleBounds.left
        assertTrue("NavBar title should stay readable (>= 120dp), was $titleWidth", titleWidth >= 120.dp)
    }

    @Test fun sessionPageHeaderIsCompactTwoLineWithoutDuplicateStatsButton() {
        val s = Session(
            sessionId = "s_agy", machineId = "m1", projectId = "p1", agent = "antigravity",
            status = SessionStatus.IDLE, createdBy = "owner", title = "排查多机过滤问题",
            createdAt = ago(15), updatedAt = ago(2),
        )
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(
                Machine("m1", "workstation", online = true, status = MachineStatus(agents = listOf(AgentStatus("antigravity", available = true, loggedIn = true)))),
                Machine("m2", "laptop", online = true, status = MachineStatus()),
            ),
            projects = listOf(Project("m1", "p1", name = "Aide")),
            sessions = mapOf(s.sessionId to s),
            watched = true,
        )
        show { SessionPage(model, "s_agy", back = {}) }
        rule.onNodeWithText("排查多机过滤问题").assertIsDisplayed()
        rule.onNodeWithText("workstation").assertIsDisplayed()
        assertEquals("Duplicate Session Stats text button should not clutter SessionPage NavBar", 0, count("会话细账"))
    }

    @Test fun contactEditUsesCompactPickersResolvedNamesAndConfirmsDelete() {
        val claude = AgentStatus(
            "claude", available = true, loggedIn = true,
            models = listOf(AgentModel("claude-sonnet-4", efforts = listOf("low", "high"))),
            modes = listOf(AgentMode("ask"), AgentMode("code")),
        )
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(Machine("m1", "workstation", online = true, status = MachineStatus(agents = listOf(claude)))),
            projects = listOf(
                Project("m1", "proj-raw-id", name = "Aide 主仓库", path = "/work/aide"),
                Project("m1", "docs-raw-id", name = "文档站", path = "/work/docs"),
            ),
            watched = true,
        )
        val persona = Persona(
            personaId = "p1", name = "架构师", machineId = "m1", projectId = "proj-raw-id",
            agent = "claude", model = "claude-sonnet-4", effort = "high", mode = "code",
        )
        var finished = false
        show { ContactEditPage(model, persona) { finished = true } }

        // Shows resolved project title & localized effort instead of raw IDs.
        scrollTo("Aide 主仓库")
        rule.onNodeWithText("Aide 主仓库").assertIsDisplayed()
        assertEquals(0, count("proj-raw-id"))
        scrollTo("高")
        rule.onNodeWithText("高").assertIsDisplayed()

        // Tapping Project row opens ParamSheet with paths; selecting another project updates row.
        scrollTo("Aide 主仓库")
        rule.onNodeWithText("Aide 主仓库").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("/work/docs").assertIsDisplayed()
        rule.onNodeWithText("文档站").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("文档站").assertIsDisplayed()

        // Tapping Delete Contact asks confirmation before calling DeletePersona.
        scrollTo("删除联系人")
        rule.onNodeWithText("删除联系人").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("删除联系人「架构师」？").assertIsDisplayed()
        assertEquals(0, synchronized(asked) { asked["DeletePersona"].orEmpty().size })

        // Cancel dismisses without deleting.
        rule.onNodeWithText("取消").performClick()
        rule.waitForIdle()
        assertEquals(0, synchronized(asked) { asked["DeletePersona"].orEmpty().size })

        // Confirm actually deletes and invokes done().
        rule.onNodeWithText("删除联系人").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("删除").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["DeletePersona"].orEmpty().size == 1 } && finished }
    }

    private fun multiMachineWorld(): World {
        val m1Projects = (1..5).map { i -> Project("m1", "p$i", name = "仓库 $i", path = "/work/repo-$i") }
        val claude = AgentStatus("claude", available = true, loggedIn = true)
        val openConvs = (1..7).map { i ->
            Session(sessionId = "c$i", machineId = "m1", projectId = "p1", agent = "claude", status = SessionStatus.IDLE, createdBy = "owner", title = "对话标题 $i", createdAt = ago((i * 10).toLong()), updatedAt = ago(i.toLong()))
        }
        return World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(
                Machine("m1", "workstation", online = true, status = MachineStatus(agents = listOf(claude))),
                Machine("m2", "laptop", online = true, status = MachineStatus(agents = listOf(AgentStatus("codex", available = true, loggedIn = true)))),
            ),
            projects = m1Projects + Project("m2", "lp1", name = "Laptop Repo"),
            sessions = openConvs.associateBy { it.sessionId },
            watched = true,
        )
    }

    @Test fun roomPageRoundtableLimitSitsBelowSegmented() {
        world.value = multiMachineWorld()
        show { RoomPage(model, "m1", "r1", openSession = {}, back = {}) }
        rule.waitUntil(5_000) { rule.onAllNodesWithContentDescription("讨论方式：圆桌 · 6 轮").fetchSemanticsNodes().isNotEmpty() }
        rule.onNodeWithContentDescription("讨论方式：圆桌 · 6 轮").performClick()
        rule.waitForIdle()
        val segBounds = rule.onNodeWithText("自主圆桌").getUnclippedBoundsInRoot()
        val limitBounds = rule.onNodeWithText("轮次上限：最多 6 轮").getUnclippedBoundsInRoot()
        assertTrue("Round limit row should sit below its mode (${limitBounds.top} >= ${segBounds.bottom})", limitBounds.top >= segBounds.bottom)
    }

    @Test fun newRoomGroupsByMachineAndUsesSheetOverFourProjects() {
        world.value = multiMachineWorld()
        show { NewRoomPage(model, back = {}, opened = {}) }
        rule.onNodeWithText("workstation").assertIsDisplayed()
        rule.onNodeWithText("laptop").assertIsDisplayed()
        rule.onNodeWithText("Claude Code").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("项目：").assertIsDisplayed()
        rule.onNodeWithText("仓库 1").assertIsDisplayed()
        assertEquals("Should not render all 5 project chips inline", 0, count("仓库 5"))
        rule.onNodeWithText("仓库 1").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("仓库 5").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("仓库 5").assertIsDisplayed()
    }

    @Test fun botPageFoldsOpenConvsUsesOverflowMenuAndShowsProjectName() {
        world.value = multiMachineWorld()
        show { BotPage(model, "m:m1/claude", openSession = {}, edit = {}, back = {}) }
        rule.onNodeWithContentDescription("项目：仓库 1", substring = true).assertIsDisplayed()
        scrollTo("展开全部（7）")
        rule.onNodeWithText("展开全部（7）").assertIsDisplayed()
        assertEquals("7th open conversation should be folded initially", 0, count("对话标题 7"))
        rule.onNodeWithText("展开全部（7）").performClick()
        rule.waitForIdle()
        scrollTo("对话标题 7")
        rule.onNodeWithText("对话标题 7").assertIsDisplayed()
        assertTrue(rule.onAllNodesWithContentDescription("更多操作").fetchSemanticsNodes().isNotEmpty())
        rule.onAllNodesWithContentDescription("更多操作").onFirst().performClick()
        rule.waitForIdle()
        rule.onNodeWithText("归档").assertIsDisplayed()
    }
}
