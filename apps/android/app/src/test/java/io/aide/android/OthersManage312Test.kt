package io.aide.android

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentStatus
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotPage
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.PageFeedback
import io.aide.android.ui.SessionsTab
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
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.Instant
import java.util.Locale

/**
 * 工单 #312: the owner archives, and once archived deletes, a session another agent started: from its group on the
 * bot's page, by the ⋯ each row shows, and from Home's archived list. Deleting is asked first; only the archived have it.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class OthersManage312Test {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableListOf<Pair<String, String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private val now = Instant.now()

    private val handed = Session(sessionId = "s2", machineId = "m1", projectId = "aide", agent = "claude", status = SessionStatus.IDLE, createdBy = "c1", title = "派来的活",
        createdAt = now.minusSeconds(900).toString(), updatedAt = now.minusSeconds(600).toString())

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val id = runCatching { Json.parseToJsonElement(request.body.readUtf8()).jsonObject["sessionId"]?.jsonPrimitive?.content }.getOrNull().orEmpty()
                synchronized(asked) { asked += method to id }
                val out = if (method == "ArchiveSession") "{\"session\":${Json.encodeToString(Session.serializer(), handed.copy(status = SessionStatus.ARCHIVED))}}" else "{}"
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

    private fun show(s: Session, page: @Composable () -> Unit) {
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.39", account = "owner"),
            machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true, version = "0.2.39",
                status = MachineStatus(platform = "windows/amd64", version = "0.2.39", agents = listOf(AgentStatus("claude", available = true, loggedIn = true, checkedAt = now.toString()))))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            sessions = mapOf(s.sessionId to s),
            watched = true,
        )
        rule.setContent {
            androidx.compose.runtime.CompositionLocalProvider(LocalSessions provides world.value.sessions.values) {
                AideTheme { Scaffold(Modifier.fillMaxSize(), snackbarHost = { PageFeedback(model) }, containerColor = MaterialTheme.colorScheme.background) { pad -> Box(Modifier.padding(pad)) { page() } } }
            }
        }
        rule.waitForIdle()
    }

    private fun scrollTo(text: String) = rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText(text, substring = true))
    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun calls(method: String) = synchronized(asked) { asked.filter { it.first == method }.map { it.second } }

    /** 删除 in the open menu, then in the alert that asks. */
    private fun delete() {
        rule.onNodeWithText("删除").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("删除「派来的活」？").assertExists()
        assertEquals("asked first", emptyList<String>(), calls("DeleteSession"))
        rule.onNodeWithText("删除").performClick()
        rule.waitUntilMain(5_000) { "s2" !in world.value.sessions }
        assertEquals(listOf("s2"), calls("DeleteSession"))
        rule.waitUntilMain(5_000) { count("已删除「派来的活」") > 0 }
    }

    @Test fun onTheBotsPageArchivedThenDeleted() {
        show(handed) { BotPage(model, "m:m1/claude", openSession = {}, edit = {}) {} }
        scrollTo("别的 Agent 派给它的 · 1")
        rule.onNodeWithText("别的 Agent 派给它的 · 1", substring = true).performClick()
        rule.waitForIdle()
        // Its row in the group shows its ⋯; not archived, it has no delete.
        rule.onAllNodesWithContentDescription("更多操作").onLast().performClick()
        rule.waitForIdle()
        assertEquals(0, count("删除"))
        rule.onNodeWithText("归档").performClick()
        rule.waitUntilMain(5_000) { "s2" in calls("ArchiveSession") && world.value.sessions["s2"]?.status == SessionStatus.ARCHIVED }
        scrollTo("已归档（1）")
        rule.onNodeWithText("已归档（1）").performClick()
        rule.waitForIdle()
        scrollTo("派来的活")
        rule.onAllNodesWithContentDescription("更多操作").onLast().performClick()
        rule.waitForIdle()
        assertEquals(1, count("取消归档"))
        delete()
        assertEquals("the group goes with its last one", 0, count("收起已归档"))
    }

    @Test fun onHomeTheArchivedAreDeletedByALongPress() {
        show(handed.copy(status = SessionStatus.ARCHIVED)) { SessionsTab(model) {} }
        scrollTo("已归档（1）")
        rule.onNodeWithText("已归档（1）").performClick()
        rule.waitForIdle()
        scrollTo("派来的活")
        rule.onNodeWithText("派来的活").performTouchInput { longClick() }
        rule.waitForIdle()
        delete()
        assertFalse(world.value.sessions.containsKey("s2"))
        assertTrue(calls("ArchiveSession").isEmpty())
    }
}
