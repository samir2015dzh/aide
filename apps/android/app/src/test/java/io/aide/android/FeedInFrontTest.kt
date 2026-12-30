package io.aide.android

import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.ConnectClient
import io.aide.android.api.LocalApi
import io.aide.android.model.AppModel
import io.aide.android.model.SessionFeed
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okio.Buffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** An open session streams only while the app is in front, and then goes on after the last event it has. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class FeedInFrontTest {
    private val after = java.util.Collections.synchronizedList(mutableListOf<String>())

    /** Gives one event and stays open, as the core's stream does while a session goes on. */
    private val core = object : Dispatcher() {
        override fun dispatch(request: RecordedRequest): MockResponse {
            if (!request.path.orEmpty().endsWith("StreamSessionEvents")) return MockResponse().setBody("{}")
            val asked = ConnectClient.json.parseToJsonElement(request.body.readByteArray().drop(5).toByteArray().decodeToString()).jsonObject
            val from = asked["afterSeq"]?.jsonPrimitive?.content ?: "0"
            after += from
            val event = """{"seq":"${from.toLong() + 1}","ts":"2026-12-20T08:00:00Z","userMessage":{"text":"hi","from":"owner"}}"""
            return MockResponse().setBody(Buffer().write(ConnectClient.envelope(0, event.encodeToByteArray()))).setHeader("Content-Length", "100000")
        }
    }

    private fun waitFor(what: String, done: () -> Boolean) {
        val until = System.currentTimeMillis() + 15_000
        while (!done()) {
            assertTrue(what, System.currentTimeMillis() < until)
            shadowOf(Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(100))
            Thread.sleep(10)
        }
    }

    @Test fun streamsWhileInFrontOnly() {
        val server = MockWebServer().apply { dispatcher = core; start() }
        val model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        val front = AppModel::class.java.getDeclaredField("_canPoll").apply { isAccessible = true }.get(model) as MutableStateFlow<Boolean>
        val feed = SessionFeed(model, "s1")
        val job = feed.start(CoroutineScope(Dispatchers.Main))
        try {
            waitFor("the first event") { feed.lastSeq == 1L }
            front.value = false // the screen went off; the connection service keeps the core
            repeat(50) { shadowOf(Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(100)) }
            assertEquals(listOf("0"), after.toList())
            front.value = true
            waitFor("streamed again") { feed.lastSeq == 2L }
            assertEquals(listOf("0", "1"), after.toList())
        } finally {
            job.cancel()
            server.shutdown()
        }
    }
}
