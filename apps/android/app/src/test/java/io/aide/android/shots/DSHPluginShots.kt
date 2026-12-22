package io.aide.android.shots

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
import io.aide.android.api.AgentStatus
import io.aide.android.api.DSHBridge
import io.aide.android.api.DSHSession
import io.aide.android.api.DSHSessionEntry
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.createMainThreadComposeRule
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotPage
import io.aide.android.ui.BotSettingsPage
import io.aide.android.ui.DSHSessionPage
import io.aide.android.ui.GrokEngine
import java.time.Instant
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * DSH's Aide plugin installed and not answering (工单 #307), on DSH's page, its settings page and a session of its own:
 * silent in an open DSH Desktop, and waiting for a restart. Run with `./gradlew :app:testDebugUnitTest -Pshots`.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
class DSHPluginShots {
    @get:Rule val rule = createMainThreadComposeRule()

    private fun model(offline: String, installed: String): AppModel {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        val server = MockWebServer()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest) = MockResponse().setHeader("Content-Type", "application/json").setBody(
                when (request.path.orEmpty().substringAfterLast('/')) {
                    "ListDSHSessions" -> """{"bridges":[{"machineId":"m1","bridge":{"state":"DSH_BRIDGE_STATE_NOT_RUNNING","latestVersion":"0.7.0","offline":"$offline","installedVersion":"$installed"}}]}"""
                    "ReadDSHSession" -> """{"session":{"sessionId":"d1","title":"整理发版检查清单","cwd":"/work/aide","state":"DSH_SESSION_STATE_IDLE","takeover":true},"events":[{"seq":"1","userMessage":{"text":"检查构建脚本","from":"owner"}},{"seq":"2","agentMessage":{"text":"脚本没问题，可以发版。"}}]}"""
                    else -> "{}"
                },
            )
        }
        server.start()
        val m = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(m, LocalApi(server.port.toLong(), "t"))
        val dsh = AgentStatus("deepseek", available = true, loggedIn = true, version = "1.4.0", checkedAt = Instant.now().toString(), dshBridge = DSHBridge("DSH_BRIDGE_STATE_NOT_RUNNING", latestVersion = "0.7.0", offline = offline, installedVersion = installed))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>).value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.40", account = "owner"),
            machines = listOf(Machine("m1", "work-pc", online = true, status = MachineStatus(agents = listOf(dsh)))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            watched = true,
        )
        return m
    }

    private fun shot(name: String, vararg wait: String, content: @Composable () -> Unit) {
        GrokEngine.source = GrokFixture
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { content() } } }
        rule.waitUntil(5_000) { wait.all { rule.onAllNodesWithText(it, substring = true).fetchSemanticsNodes().isNotEmpty() } }
        rule.waitForIdle()
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    }

    private val entry = DSHSessionEntry("m1", "work-pc", DSHSession("d1", "整理发版检查清单", cwd = "/work/aide", state = "DSH_SESSION_STATE_IDLE", takeover = true))

    @Test fun page() = model(SILENT, "0.3.0").let { m -> shot("307-android-bot-silent", "重新安装") { BotPage(m, "m:m1/deepseek", {}, {}) {} } }

    @Test fun home() = model(SILENT, "0.3.0").let { m -> shot("307-android-home-silent", "去重新安装") { io.aide.android.ui.SessionsTab(m) {} } }

    @Test fun settings() = model(SILENT, "0.3.0").let { m -> shot("307-android-settings-silent", "重新安装") { BotSettingsPage(m, "m:m1/deepseek", edit = {}) {} } }

    @Test fun session() = model(SILENT, "0.3.0").let { m -> shot("307-android-session-silent", "重新安装", "脚本没问题") { DSHSessionPage(m, entry) {} } }

    @Test fun sessionRestart() = model("DSH_BRIDGE_OFFLINE_RESTART", "0.7.0").let { m -> shot("307-android-session-restart", "还没重启", "脚本没问题") { DSHSessionPage(m, entry) {} } }

    private companion object {
        const val SILENT = "DSH_BRIDGE_OFFLINE_SILENT"
    }
}
