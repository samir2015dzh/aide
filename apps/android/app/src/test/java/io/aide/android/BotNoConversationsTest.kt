package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentStatus
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.model.AppModel
import io.aide.android.model.World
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
 * 所有者 2026-12-11: a coding agent's page with no conversation yet shows no 「写第一条，就开始和它的对话」 (it sat out of
 * line with the page); 对话 says it is empty, its line in line with its heading.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class BotNoConversationsTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.enqueue(MockResponse().setBody("{}"))
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        val world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.29", account = "owner"),
            machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true, version = "0.2.29",
                status = MachineStatus(platform = "windows/amd64", version = "0.2.29", agents = listOf(AgentStatus("claude", available = true, loggedIn = true, checkedAt = Instant.now().toString()))))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            sessions = emptyMap(),
            watched = true,
        )
    }

    @After fun tearDown() = server.shutdown()

    @Test fun noConversationYetSaysItOnceInLine() {
        rule.setContent {
            androidx.compose.runtime.CompositionLocalProvider(LocalSessions provides emptyList()) {
                AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { BotPage(model, "m:m1/claude", openSession = {}, edit = {}) {} } }
            }
        }
        rule.waitForIdle()
        rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText("聊过：在下面写一条。", substring = true))
        assertEquals(0, rule.onAllNodesWithText("写第一条", substring = true).fetchSemanticsNodes().size)
        // The page's own headings are in line with it, and no task is told of where there is none.
        assertEquals(0, rule.onAllNodesWithText("还没有任务。", substring = true).fetchSemanticsNodes().size)
        val conversations = rule.onNodeWithText("聊过：在下面写一条。", substring = true).fetchSemanticsNode().boundsInRoot.left
        val heading = rule.onNodeWithText("对话").fetchSemanticsNode().boundsInRoot.left
        assertEquals("near the heading's line", heading, conversations, 8f)
    }
}
