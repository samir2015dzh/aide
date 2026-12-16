package io.aide.android.shots

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.ExperimentalRoborazziApi
import com.github.takahirom.roborazzi.captureRoboImage
import com.github.takahirom.roborazzi.captureScreenRoboImage
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import io.aide.android.api.AgentCapabilities
import io.aide.android.api.AgentStatus
import io.aide.android.api.AgentUpdate
import io.aide.android.api.ClaudeDesktop
import io.aide.android.api.DSHBridge
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.createMainThreadComposeRule
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotSettingsPage
import io.aide.android.ui.DevicesTab
import io.aide.android.ui.GrokEngine
import io.aide.android.ui.HomeLinkCard
import java.time.Instant
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * The machine page and the home page's 链路 card as the owner saw them on 2026-12-16 (工单 #286 and the two asks added
 * to it): one computer online with Claude Code (signed in, an update out), Antigravity and DSH, one offline, and the
 * projects of the first. Light, in Chinese. Run with `./gradlew :app:recordRoborazziDebug -Pshots`.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h2400dp-port-notnight-xxhdpi")
class MachinePageShots {
    @get:Rule val rule = createMainThreadComposeRule()

    private fun model(): AppModel {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        val m = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(m, LocalApi(1, "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>).value = world()
        return m
    }

    private fun shot(name: String, content: @Composable () -> Unit) {
        GrokEngine.source = GrokFixture
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { content() } } }
        rule.waitForIdle()
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    }

    @Test fun machines() = model().let { m -> shot("286-machines") { DevicesTab(m) {} } }

    /** A project's sheet: its auto-allow and its ignore rules, where the list no longer says them. */
    @OptIn(ExperimentalRoborazziApi::class)
    @Test fun projectSheet() = model().let { m ->
        shot("286-project-sheet") { DevicesTab(m) {} }
        rule.onNodeWithText("workspace").performClick()
        androidx.test.espresso.IdlingPolicies.setMasterPolicyTimeout(5, java.util.concurrent.TimeUnit.SECONDS)
        runCatching { rule.waitForIdle() }
        rule.mainClock.advanceTimeBy(1_000)
        org.robolectric.shadows.ShadowLooper.idleMainLooper()
        captureScreenRoboImage("build/outputs/roborazzi/286-project-sheet.png")
    }

    @Test fun agentPage() = model().let { m -> shot("286-agent-page") { BotSettingsPage(m, "m:m1/claude", edit = {}) {} } }

    @Test fun link() = shot("286-link") {
        Box(Modifier.padding(16.dp)) { HomeLinkCard(world().machines, emptyList()) }
    }

    companion object {
        private fun ago(min: Long) = Instant.now().minusSeconds(min * 60).toString()

        fun world(): World {
            val claude = AgentStatus(
                "claude", available = true, loggedIn = true, version = "2.1.333", checkedAt = ago(0),
                desktop = ClaudeDesktop(installed = true, signedIn = true),
                update = AgentUpdate("AGENT_UPDATE_STATE_AVAILABLE", latest = "2.1.348"),
                signedInAs = "owner@example.com",
                capabilities = AgentCapabilities(loginInAide = true, relogin = true),
            )
            val agy = AgentStatus("antigravity", available = true, loggedIn = true, version = "1.5.2", checkedAt = ago(0), capabilities = AgentCapabilities(loginInAide = true))
            val dsh = AgentStatus("deepseek", available = true, loggedIn = true, version = "1.4.0", checkedAt = ago(0), dshBridge = DSHBridge("DSH_BRIDGE_STATE_RUNNING", version = "0.3.1", latestVersion = "0.3.1"))
            val work = Machine(
                machineId = "m1", machineName = "work-pc", online = true, version = "0.2.32",
                status = MachineStatus(platform = "windows/amd64", version = "0.2.32", agents = listOf(claude, agy, dsh)),
            )
            val big = Machine(machineId = "m2", machineName = "home-pc", online = false, version = "0.2.32")
            fun p(id: String, path: String, ignore: Boolean = true, allow: String = "") =
                Project("m1", id, name = id, path = path, hasAntigravityIgnore = ignore, acpAutoAllow = allow)
            return World(
                status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.32", account = "owner"),
                machines = listOf(work, big),
                projects = listOf(
                    p("aide-bridge", "C:\\Users\\me\\.dsh\\aide-bridge"),
                    p("workspace", "D:\\workspace"),
                    p("handover", "C:\\Users\\me\\AppData\\Local\\Aide\\profiles\\default\\handover"),
                    p("misc", "D:\\misc", ignore = false),
                    p("aide", "D:\\repos\\aide", allow = "session"),
                    p("notes", "D:\\notes", ignore = false),
                ),
                watched = true,
            )
        }
    }
}
