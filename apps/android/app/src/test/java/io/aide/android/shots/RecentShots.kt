package io.aide.android.shots

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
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
import io.aide.android.ui.SessionsTab
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.Instant
import java.util.Locale

/** 工单 #272: Home with 25 finished sessions, as in the owner's screenshot: 最近 shows five and 查看全部 25 个. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class RecentShots {
    @get:Rule val rule = createComposeRule()
    private val titles = listOf("点检电子化 #4：口径裁定", "点检电子化 #3 收尾：rebase", "点检电子化 #2 #3：异步上传", "PRM 第14轮：公开化脱敏", "润色 Upwork 本地化 QA 提案")

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        val now = Instant.now()
        val model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(1, "t"))
        @Suppress("UNCHECKED_CAST")
        val world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.27", account = "owner"),
            machines = listOf(
                Machine(machineId = "m1", machineName = "alexwork", online = true, status = MachineStatus(platform = "windows/amd64")),
                Machine(machineId = "m2", machineName = "bigalex", online = true, status = MachineStatus(platform = "linux/amd64")),
            ),
            projects = listOf(Project("m1", "aide", name = "claudews")),
            sessions = (1..25).map { i ->
                Session(
                    sessionId = "s$i", machineId = "m1", projectId = "aide", agent = "claude", status = SessionStatus.IDLE, createdBy = "owner",
                    title = titles.getOrElse(i - 1) { "整理第 $i 份材料" }, createdAt = now.minusSeconds(i * 3600L + 60).toString(), updatedAt = now.minusSeconds(i * 3600L).toString(),
                )
            }.associateBy { it.sessionId },
            watched = true,
        )
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { SessionsTab(model) {} } } }
        rule.waitForIdle()
    }

    @Test fun home() {
        rule.onAllNodes(hasScrollToIndexAction()).onFirst().performScrollToNode(hasText("查看全部 25 个"))
        rule.waitForIdle()
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/272-home-recent.png")
    }
}
