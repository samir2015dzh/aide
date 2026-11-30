package io.aide.android

import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.api.Room
import io.aide.android.model.AppModel
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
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
 * 工单 #202: a personal agent's conversation is archived through the core's UpdateRoom on its host, by its id; a host
 * from before #202 leaves it as it was, and that is said rather than taken for archived.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class DirectConvArchiveTest {
    private val server = MockWebServer()
    private lateinit var model: AppModel
    private val room = Room(roomId = "room_1", name = "Hermes Agent", hostMachineId = "m1", direct = true, title = "查一下明天的航班", updatedAt = "2026-11-30T09:10:00Z")

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
    }

    @After fun tearDown() = server.shutdown()

    @Test fun archivedOnItsHost() = runBlocking {
        server.enqueue(MockResponse().setBody("""{"roomId":"room_1","hostMachineId":"m1","direct":true,"archived":true}""").setHeader("Content-Type", "application/json"))
        assertNull(model.archiveRoom(room, true))
        val r = server.takeRequest()
        assertEquals("/aide.local.v1.LocalService/UpdateRoom", r.path)
        val body = r.body.readUtf8()
        assertTrue(body, body.contains("\"machineId\":\"m1\"") && body.contains("\"roomId\":\"room_1\"") && body.contains("\"archived\":true"))
    }

    @Test fun anOlderHostSaysSo() = runBlocking {
        server.enqueue(MockResponse().setBody("""{"roomId":"room_1","hostMachineId":"m1","direct":true}""").setHeader("Content-Type", "application/json"))
        assertNotNull(model.archiveRoom(room, true))
    }
}
