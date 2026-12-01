package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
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
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.handedArchived
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotPage
import io.aide.android.ui.LocalSessions
import kotlinx.coroutines.flow.MutableStateFlow
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.Instant
import java.util.Locale

/**
 * 工单 #224: on a coding agent's page, what other agents handed it is one line with its count, folded as the archived
 * are; opened, every one; those of them archived apart inside it, never lost from the page; archiving one takes it off
 * the count.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class OthersFoldedTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private val now = Instant.now()

    private fun s(id: String, title: String, by: String, min: Long, status: String = SessionStatus.IDLE) =
        Session(sessionId = id, machineId = "m1", projectId = "aide", agent = "claude", status = status, createdBy = by, title = title,
            createdAt = now.minusSeconds(min * 60 + 60).toString(), updatedAt = now.minusSeconds(min * 60).toString())

    private val sessions = listOf(
        s("s1", "我自己开的", "owner", 5),
        s("s2", "派来的甲", "c1", 10),
        s("s3", "派来的乙", "c1", 20),
        s("s4", "派来的已归档", "c1", 30, SessionStatus.ARCHIVED),
    )

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.enqueue(MockResponse().setBody("{}"))
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = world(sessions)
    }

    @After fun tearDown() = server.shutdown()

    private fun world(list: List<Session>) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.24", account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true, version = "0.2.24",
            status = MachineStatus(platform = "windows/amd64", version = "0.2.24", agents = listOf(AgentStatus("claude", available = true, loggedIn = true, checkedAt = now.toString()))))),
        projects = listOf(Project("m1", "aide", name = "Aide")),
        sessions = list.associateBy { it.sessionId },
        watched = true,
    )

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size

    @Test fun foldedWithItsCountOpenedToEveryOne() {
        rule.setContent {
            androidx.compose.runtime.CompositionLocalProvider(LocalSessions provides world.value.sessions.values) {
                AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { BotPage(model, "m:m1/claude", openSession = {}, edit = {}) {} } }
            }
        }
        rule.waitForIdle()
        rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText("别的 agent 派给它的 · 2", substring = true))
        // Folded: they show only where its tasks are (任务动态, its own section), not in its conversations.
        val (a0, b0) = count("派来的甲") to count("派来的乙")
        assertEquals("the archived one is in no list yet", 0, count("派来的已归档"))
        rule.onNodeWithText("别的 agent 派给它的 · 2", substring = true).performClick()
        rule.waitForIdle()
        rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText("已归档（1）"))
        assertEquals("opened: each once more", a0 + 1, count("派来的甲"))
        assertEquals(b0 + 1, count("派来的乙"))
        assertEquals("the archived of them apart, folded", 0, count("派来的已归档"))
        rule.onNodeWithText("已归档（1）").performClick()
        rule.waitForIdle()
        rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText("派来的已归档", substring = true))
        assertEquals(1, count("派来的已归档"))
        // One archived (its machine says so): one fewer on the count, one more archived.
        world.value = world(sessions.map { if (it.sessionId == "s2") it.copy(status = SessionStatus.ARCHIVED) else it })
        rule.waitForIdle()
        assertEquals(1, count("别的 agent 派给它的 · 1"))
        assertEquals(1, count("收起已归档"))
    }

    @Test fun theArchivedOfThemAreFoundApart() {
        assertEquals(listOf("s4"), handedArchived("m1", "claude", sessions).map { it.sessionId })
        assertEquals(emptyList<String>(), handedArchived("m1", "codex", sessions).map { it.sessionId })
    }
}
