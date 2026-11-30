package io.aide.android

import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Locale

/**
 * 工单 #199: an archived conversation deleted from a coding agent's page goes through the core's DeleteSession, by its
 * id, and leaves the list at once; the open one beside it stays. One the core didn't delete stays, and says why.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class ArchivedDeleteTest {
    private val server = MockWebServer()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private val gone = Session(sessionId = "s1", machineId = "m1", projectId = "aide", agent = "claude", status = SessionStatus.ARCHIVED, createdBy = "owner", title = "测试对话", createdAt = "2026-11-30T09:00:00Z", updatedAt = "2026-11-30T09:10:00Z")
    private val kept = gone.copy(sessionId = "s2", status = SessionStatus.IDLE, title = "留着的对话")

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.21", account = "owner"),
            sessions = listOf(gone, kept).associateBy { it.sessionId },
            watched = true,
        )
    }

    @After fun tearDown() = server.shutdown()

    @Test fun deletedItLeavesTheListAtOnce() = runBlocking {
        server.enqueue(MockResponse().setBody("{}").setHeader("Content-Type", "application/json"))
        assertNull(model.deleteConversation(gone))
        val r = server.takeRequest()
        assertEquals("/aide.local.v1.LocalService/DeleteSession", r.path)
        assertEquals("""{"sessionId":"s1"}""", r.body.readUtf8())
        assertFalse("s1" in world.value.sessions)
        assertTrue("s2" in world.value.sessions)
    }

    @Test fun notDeletedItStaysAndSaysWhy() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(404).setBody("""{"code":"not_found","message":"no such session"}"""))
        assertNotNull(model.deleteConversation(gone))
        assertTrue("s1" in world.value.sessions)
        assertTrue("s2" in world.value.sessions)
    }
}
