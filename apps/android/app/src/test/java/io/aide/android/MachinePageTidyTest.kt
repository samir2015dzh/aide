package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.shots.MachinePageShots
import io.aide.android.ui.AideTheme
import io.aide.android.ui.DevicesTab
import java.util.Locale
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
 * The machine page tidied (工单 #286 and the machine card added to it, 2026-12-16), on the world the owner's
 * screenshots show: the projects say no file name and keep what is set on them in a sheet, the agent's name under its
 * machine is said without the machine, its version once, and the filter's counts all count the same thing.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h2400dp-port-xxhdpi")
class MachinePageTidyTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += request.body.readUtf8() }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>).value = MachinePageShots.world()
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { DevicesTab(model) {} } } }
        rule.waitForIdle()
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String, substring: Boolean = false) = rule.onAllNodesWithText(text, substring = substring).fetchSemanticsNodes().size

    @Test fun theMachineCardSaysEachThingOnce() {
        // The capsules count coding agents, "全部" too: 3 in all, 3 on work-pc, none on home-pc.
        rule.onNodeWithText("全部  3").assertIsDisplayed()
        rule.onNodeWithText("work-pc  3").assertIsDisplayed()
        rule.onNodeWithText("home-pc  0").assertIsDisplayed()
        // Under work-pc's head, Claude Code is not "Claude Code · work-pc", and its version is said once, as v….
        rule.onNodeWithText("Claude Code").assertIsDisplayed()
        assertEquals(0, count("Claude Code · work-pc"))
        assertEquals(1, count("v2.1.333"))
        // Its account is a row of its table, "账号" and the address; Antigravity's says, as short, it names none.
        rule.onNodeWithText("owner@example.com").assertIsDisplayed()
        assertEquals(2, count("账号"))
        rule.onNodeWithText("不报出").assertIsDisplayed()
        assertEquals(0, count("Antigravity 不报出登录的是哪个 Google 账号", substring = true))
        // Why its account can't be switched from here is a tap away.
        rule.onNodeWithText("怎么换号…").performClick()
        assertEquals(1, count("Antigravity 不报出登录的是哪个 Google 账号", substring = true))
        // An idle machine with no limit doesn't say "0 个进行中".
        assertEquals(0, count("0 个进行中"))
    }

    @Test fun projectsShowNoFileNameAndKeepTheirSettingsInASheet() {
        rule.onNodeWithText("展开全部（6）").performClick()
        rule.waitForIdle()
        assertEquals(0, count(".antigravityignore", substring = true))
        assertEquals(0, count("忽略", substring = true))
        // Only what is not the default is said on the list: aide's auto-allow.
        assertEquals(1, count("自动放行：", substring = true))
        rule.onNodeWithText("自动放行：本会话同类").assertIsDisplayed()

        // Its sheet: its ignore rules said in words, and its auto-allow chosen there.
        rule.onNodeWithText("workspace").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("忽略规则").assertIsDisplayed()
        rule.onNodeWithText("已设置：部分路径不进它的上下文").assertIsDisplayed()
        rule.onNodeWithText("单次只读").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["SetProjectAutoAllow"] != null } }
        val body = synchronized(asked) { asked.getValue("SetProjectAutoAllow").single() }
        assertTrue(body, body.contains("\"projectId\":\"workspace\"") && body.contains("\"acpAutoAllow\":\"once\""))
    }
}
