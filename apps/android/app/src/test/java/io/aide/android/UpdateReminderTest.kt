package io.aide.android

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.mutableStateOf
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.model.AppModel
import io.aide.android.model.UpdateKind
import io.aide.android.model.World
import io.aide.android.model.pendingUpdates
import io.aide.android.shots.MachinePageShots
import io.aide.android.ui.AideTheme
import io.aide.android.ui.Root
import io.aide.android.ui.UpdatesBanner
import java.util.Locale
import java.util.concurrent.TimeUnit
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
 * The update reminder (所有者 2026-12-16, 样式 A): what can be updated is counted on the 机器 tab, said in a blue banner at
 * the top of its page with one button for all, and marked on its agent's row; what can't be done now (a machine off)
 * is not counted.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h2400dp-port-xxhdpi")
class UpdateReminderTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    /** The agent's update answered slowly, as a command line's updater runs a while. */
    @Volatile private var slow = false
    private lateinit var model: AppModel

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += request.body.readUtf8() }
                val body = when (method) {
                    "UpdateMachineAgent" -> """{"succeeded":true,"version":"2.1.348"}"""
                    "UpdateMachine" -> """{"version":"0.2.32","latest":"0.2.33","outcome":"updating"}"""
                    else -> "{}"
                }
                return MockResponse().setBody(body).setHeader("Content-Type", "application/json")
                    .apply { if (slow && method == "UpdateMachineAgent") setBodyDelay(800, TimeUnit.MILLISECONDS) }
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>).value = MachinePageShots.updatesWorld()
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_phase").apply { isAccessible = true }.get(model) as MutableStateFlow<AppModel.Phase>).value = AppModel.Phase.Ready
    }

    @After fun tearDown() = server.shutdown()

    @Test fun whatCanBeUpdatedIsWhatAnOnlineMachineReports() {
        val ups = pendingUpdates(MachinePageShots.updatesWorld().machines)
        assertEquals(listOf(UpdateKind.AGENT, UpdateKind.DSH_PLUGIN, UpdateKind.AIDE), ups.map { it.kind })
        assertTrue(ups.all { it.machine.machineId == "m1" })
        assertEquals(listOf("2.1.348", "0.3.2", "0.2.33"), ups.map { it.to })
    }

    /** Through the app: the tab's count, its page's banner and row, and one press sending each update to work-pc. */
    @Test fun theMachinesTabCountsThemAndItsPageUpdatesThemAll() {
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { Root(model) } } }
        rule.waitForIdle()
        rule.onNodeWithContentDescription("3 项可以更新").assertIsDisplayed()
        rule.onNodeWithText("机器").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("有 3 项可以更新").assertIsDisplayed()
        rule.onNodeWithText("Claude Code · DSH 插件 · Aide · work-pc").assertIsDisplayed()
        // work-pc's row says it; home-pc's, off, says its state, not a pill to press.
        assertEquals(1, rule.onAllNodesWithText("新版 2.1.348").fetchSemanticsNodes().size)
        rule.onNodeWithText("全部更新").performClick()
        rule.waitUntilMain(5_000) { synchronized(asked) { asked["UpdateMachine"] != null } }
        synchronized(asked) {
            assertTrue(asked["UpdateMachineAgent"]!!.single().let { "\"machineId\":\"m1\"" in it && "\"name\":\"claude\"" in it })
            assertTrue(asked["InstallDSHBridge"]!!.single().contains("\"machineId\":\"m1\""))
            assertTrue(asked["UpdateMachine"]!!.single().contains("\"machineId\":\"m1\""))
        }
    }

    /**
     * 工单 #297 #8: the run is the app's, so the banner gone (scrolled away, the tab left) while the first update is on its
     * way, the rest are still updated, and how it went is kept for the banner to show again.
     */
    @Test fun updatingAllGoesOnWithTheBannerGone() {
        slow = true
        val ups = pendingUpdates(MachinePageShots.updatesWorld().machines)
        val shown = mutableStateOf(true)
        rule.setContent { AideTheme { Column { if (shown.value) UpdatesBanner(model, ups) } } }
        rule.onNodeWithText("全部更新").performClick()
        rule.waitUntilMain(5_000) { synchronized(asked) { asked["UpdateMachineAgent"] != null } }
        rule.runOnIdle { shown.value = false }
        rule.waitUntilMain(10_000) { synchronized(asked) { asked["UpdateMachine"] != null } }
        rule.waitUntilMain(10_000) { !model.updateRun.value.busy }
        synchronized(asked) {
            assertEquals(1, asked["InstallDSHBridge"]!!.size)
            assertEquals(1, asked["UpdateMachine"]!!.size)
        }
        assertEquals(emptyList<String>(), model.updateRun.value.failed)
    }
}
