package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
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
import io.aide.android.ui.RECENT_PREVIEW
import io.aide.android.ui.SessionsTab
import kotlinx.coroutines.flow.MutableStateFlow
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
 * 工单 #272: Home's 最近 is a short preview. Of 25 finished sessions it shows the newest RECENT_PREVIEW and says how
 * many there are; 查看全部 shows them all there, 收起 folds them again; a machine picked keeps the same limit.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class HomeRecentTest {
    @get:Rule val rule = createComposeRule()

    private val now = Instant.now()
    private fun s(i: Int, machine: String) = Session(
        sessionId = "s$i", machineId = machine, projectId = "aide", agent = "claude", status = SessionStatus.IDLE, createdBy = "owner",
        title = "最近的会话 $i", createdAt = now.minusSeconds(i * 600L + 60).toString(), updatedAt = now.minusSeconds(i * 600L).toString(),
    )

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        val model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(1, "t"))
        @Suppress("UNCHECKED_CAST")
        val world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.27", account = "owner"),
            machines = listOf(
                Machine(machineId = "m1", machineName = "workstation-1", online = true, status = MachineStatus(platform = "windows/amd64")),
                Machine(machineId = "m2", machineName = "laptop-1", online = true, status = MachineStatus(platform = "linux/amd64")),
            ),
            projects = listOf(Project("m1", "aide", name = "Aide"), Project("m2", "aide", name = "Aide")),
            // 25 on workstation-1 (as many as the owner reported), 7 on laptop-1.
            sessions = ((1..25).map { s(it, "m1") } + (26..32).map { s(it, "m2") }).associateBy { it.sessionId },
            watched = true,
        )
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { SessionsTab(model) {} } } }
        rule.waitForIdle()
    }

    private fun shown() = (1..32).count { rule.onAllNodesWithText("最近的会话 $it").fetchSemanticsNodes().isNotEmpty() }
    private fun scrollTo(text: String) = rule.onAllNodes(hasScrollToIndexAction()).onFirst().performScrollToNode(hasText(text))

    @Test fun showsAShortPreviewThenAllOnRequest() {
        assertEquals(5, RECENT_PREVIEW)
        scrollTo("查看全部 32 个")
        assertEquals(RECENT_PREVIEW, shown())
        rule.onNodeWithText("查看全部 32 个").performClick()
        rule.waitForIdle()
        scrollTo("最近的会话 32")
        scrollTo("收起")
        rule.onNodeWithText("收起").performClick()
        rule.waitForIdle()
        scrollTo("查看全部 32 个")
        assertEquals(RECENT_PREVIEW, shown())
    }

    @Test fun aPickedMachineKeepsTheSameLimit() {
        rule.onNodeWithText("laptop-1", substring = true).performClick()
        rule.waitForIdle()
        scrollTo("查看全部 7 个")
        assertEquals(RECENT_PREVIEW, shown())
        rule.onNodeWithText("查看全部 7 个").performClick()
        rule.waitForIdle()
        scrollTo("最近的会话 32")
    }
}
