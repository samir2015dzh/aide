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
import io.aide.android.api.Client
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.SelfUpdate
import io.aide.android.ui.HomeLinkCard
import io.aide.android.model.roster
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

    @Test fun updateReminder() {
        val m = model()
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>).value = updatesWorld()
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_phase").apply { isAccessible = true }.get(m) as MutableStateFlow<AppModel.Phase>).value = AppModel.Phase.Ready
        // Connected, and the background guide seen, as on the owner's phone.
        for (f in listOf("_active", "_online")) {
            @Suppress("UNCHECKED_CAST")
            (AppModel::class.java.getDeclaredField(f).apply { isAccessible = true }.get(m) as MutableStateFlow<Boolean>).value = true
        }
        m.keepalive.guideDone()
        shot("286-update-home") { io.aide.android.ui.Root(m) }
        rule.onNodeWithText("机器").performClick()
        rule.waitForIdle()
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/286-update-machines.png")
    }

    @Test fun link() = shot("286-link") {
        Box(Modifier.padding(16.dp)) { HomeLinkCard(roster(world().machines, emptyList(), emptyList(), Instant.now()), emptyList()) }
    }

    @Test fun linkBusy() = shot("286-link-busy") { Box(Modifier.padding(16.dp)) { BusyLink() } }

    @Config(qualifiers = "+night")
    @Test fun linkBusyDark() = shot("286-link-busy-dark") { Box(Modifier.padding(16.dp)) { BusyLink() } }

    /** Three personal agents, two at work on work-pc (one running, one asking), home-pc off. */
    @Composable private fun BusyLink() {
        val w = world()
        val clients = listOf(
            Client("c1", "g1", "Claude (claude.ai)", category = "personal", online = true),
            Client("c2", "g2", "ChatGPT (chatgpt.com)", category = "personal", online = true),
            Client("c3", "g3", "Muse", category = "personal"),
        )
        val now = Instant.now().toString()
        val sessions = listOf(
            Session("s1", "m1", "aide", "claude", SessionStatus.RUNNING, createdBy = "c1", createdAt = now, updatedAt = now),
            Session("s2", "m1", "workspace", "deepseek", SessionStatus.WAITING_INPUT, createdBy = "c2", createdAt = now, updatedAt = now),
            Session("s3", "m1", "notes", "claude", SessionStatus.IDLE, createdBy = "c1", createdAt = now, updatedAt = now),
        )
        HomeLinkCard(roster(w.machines, clients, sessions, Instant.now()), sessions)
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

        /** work-pc: Claude Code's 2.1.348 out, DSH's plugin out of date, Aide 0.2.33 found; home-pc off, with one out too. */
        fun updatesWorld(): World {
            val w = world()
            val work = w.machines.first { it.machineId == "m1" }
            val agents = work.status!!.agents.map { a ->
                if (a.name == "deepseek") a.copy(dshBridge = DSHBridge("DSH_BRIDGE_STATE_RUNNING", version = "0.3.1", latestVersion = "0.3.2")) else a
            }
            val home = Machine(
                machineId = "m2", machineName = "home-pc", online = false,
                status = MachineStatus(agents = listOf(AgentStatus("claude", available = true, version = "2.1.300", update = AgentUpdate("AGENT_UPDATE_STATE_AVAILABLE", latest = "2.1.348")))),
            )
            return w.copy(machines = listOf(work.copy(status = work.status.copy(agents = agents, selfUpdate = SelfUpdate(available = "0.2.33"))), home))
        }
    }
}
