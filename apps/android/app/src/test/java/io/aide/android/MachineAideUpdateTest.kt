package io.aide.android

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.SelfUpdate
import io.aide.android.model.AppModel
import io.aide.android.ui.AideTheme
import io.aide.android.ui.MachineAideUpdate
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
import java.util.Locale

/**
 * 工单 #250 on the phone, as on the desktop's machine page: Aide on another machine with a newer release out says so
 * and offers to update it; pressed, the machine is asked through the relay, and the page says it restarts on the new
 * version. With sessions running it waits for them, and updating at once is asked first. One that is the Aide app's
 * own says the app updates it, with no button.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class MachineAideUpdateTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private val bodies = mutableListOf<String>()
    private lateinit var model: AppModel

    private fun machine(su: SelfUpdate?) = Machine("m1", "vps-1", online = true, status = MachineStatus(platform = "linux/amd64", version = "0.2.1", selfUpdate = su))

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                if (method == "UpdateMachine") synchronized(bodies) { bodies += request.body.readUtf8() }
                val out = if (method == "UpdateMachine") """{"version":"0.2.1","latest":"0.2.2","outcome":"updating"}""" else "{}"
                return MockResponse().setBody(out).setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun sent() = synchronized(bodies) { bodies.toList() }

    @Test fun aNewerReleaseIsInstalledFromHere() {
        rule.setContent { AideTheme { Column { MachineAideUpdate(model, machine(SelfUpdate(available = "0.2.2"))) } } }
        rule.onNodeWithText("这台机器上的 Aide · v0.2.1").assertExists()
        rule.onNodeWithText("有新版 0.2.2。").assertExists()
        rule.onNodeWithText("更新到 0.2.2").performClick()
        rule.waitUntil(5_000) { count("正在更新到 0.2.2：那台机器会重启一下，回来后这里显示新版本。") > 0 }
        assertEquals(1, sent().size)
        assertTrue(sent()[0], sent()[0].contains("\"machineId\":\"m1\"") && !sent()[0].contains("\"now\":true"))
    }

    @Test fun waitingForItsSessionsUpdatingNowIsAskedFirst() {
        rule.setContent { AideTheme { Column { MachineAideUpdate(model, machine(SelfUpdate(available = "0.2.2", waiting = "0.2.2"))) } } }
        rule.onNodeWithText("等这台机器上正在跑的会话结束后更新到 0.2.2。").assertExists()
        assertEquals(0, count("检查更新"))
        rule.onNodeWithText("立即更新").performClick()
        rule.onNodeWithText("现在就更新 vps-1 上的 Aide？").assertExists()
        assertEquals(0, sent().size)
        rule.onAllNodesWithText("立即更新").onLast().performClick()
        rule.waitUntil(5_000) { sent().isNotEmpty() }
        assertTrue(sent()[0], sent()[0].contains("\"now\":true"))
    }

    @Test fun theAppsOwnSaysTheAppUpdatesIt() {
        rule.setContent { AideTheme { Column { MachineAideUpdate(model, machine(SelfUpdate(unsupported = "app"))) } } }
        rule.onNodeWithText("随 Aide 应用一起更新。").assertExists()
        assertEquals(0, count("检查更新"))
        assertEquals(0, count("立即更新"))
    }
}
