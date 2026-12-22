package io.aide.android

import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.ApiError
import io.aide.android.api.LocalApi
import io.aide.android.model.AppModel
import io.aide.android.model.Notice
import io.aide.android.model.UserError
import io.aide.android.model.humanError
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.IOException
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * 工单 #223: no internal exception's own text is said to the owner. A page that asked something and left before the
 * answer came (its rememberCoroutineScope cancelled: "rememberCoroutineScope left the composition", as the owner saw it
 * at the foot of a bot's page) says nothing at all — that is no failure; what the core worded is said, the phone's
 * connection to it failing is said in plain words, and a slip of the app's own code is a plain sentence.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class ErrorWordsTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = CountDownLatch(1)
    private val answer = CountDownLatch(1)

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                asked.countDown()
                answer.await(10, TimeUnit.SECONDS) // the page leaves meanwhile
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
    }

    @After fun tearDown() {
        answer.countDown()
        server.shutdown()
    }

    @Test fun whatTheRelayRefusedIsSaidInPlainWords() { // 工单 #309
        assertEquals("内容太大，服务器（中继）不收：删短一些再试。", humanError(ApiError("resource_exhausted", "too large for the server: at most 4 MiB", "relay_too_big")))
        assertEquals("这台设备在服务器（中继）上打开的连接太多了：退出 Aide 再打开，然后重试。", humanError(ApiError("unavailable", "the server has 128 connections open for this device", "relay_busy")))
    }

    @Test fun aPageThatLeftMidCallSaysNothing() {
        val model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        val said = mutableListOf<Notice>()
        model.pushSink { said += it }
        var shown by mutableStateOf(true)
        rule.setContent {
            if (shown) {
                val scope = rememberCoroutineScope()
                LaunchedEffect(Unit) { scope.launch { model.setAgentHidden("m1", "claude", true) } }
                Text("a bot's page")
            }
        }
        assertTrue("the call was made", asked.await(10, TimeUnit.SECONDS))
        shown = false // the page leaves, its scope with it
        rule.waitForIdle()
        answer.countDown()
        Thread.sleep(500)
        rule.waitForIdle()
        assertEquals("said: ${said.map { it.text }}", emptyList<String>(), said.map { it.text })
    }

    @Test fun wordsForEachKindOfFailure() {
        try {
            humanError(CancellationException("rememberCoroutineScope left the composition"))
            fail("a cancellation was said")
        } catch (_: CancellationException) {
        }
        val unexpected = "出了点问题，这一步没做成，可以再试一次。"
        val unreachable = "暂时连不上 Aide 的后台服务，稍后再试。"
        assertEquals(unexpected, humanError(IllegalStateException("rememberCoroutineScope left the composition")))
        assertEquals(unexpected, humanError(NullPointerException()))
        assertEquals(unexpected, humanError(ApiError("internal", "")))
        assertEquals(unreachable, humanError(IOException("Failed to connect to /127.0.0.1:43123")))
        assertEquals(unreachable, humanError(ApiError("unavailable", "Failed to connect to /127.0.0.1:43123")))
        assertEquals("会话 s_1 正在跑一轮", humanError(ApiError("failed_precondition", "会话 s_1 正在跑一轮")))
        assertEquals(unexpected, humanError(ApiError("failed_precondition", "session s_1a2b3c4d_01j9xyz1234567890abcdef failed")))
        assertEquals("这是 Agent 之间的只读影子对话，不能在这里发送或修改。", humanError(ApiError("failed_precondition", "read-only", reason = "room_read_only")))
        assertEquals("这台机器离线了", humanError(UserError("这台机器离线了")))
        for (s in listOf(unexpected, unreachable)) assertFalse(s.contains("composition"))
    }
}
