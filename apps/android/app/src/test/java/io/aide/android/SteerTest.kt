package io.aide.android

import io.aide.android.api.ConnectClient
import io.aide.android.api.MessageRoute
import io.aide.android.api.SendMessageRequest
import io.aide.android.api.SendMode
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionStatus
import io.aide.android.api.SteerSupport
import io.aide.android.model.Item
import io.aide.android.model.OutboxCodec
import io.aide.android.model.OutboxState
import io.aide.android.model.SendWay
import io.aide.android.model.SendWays
import io.aide.android.model.Transcript
import io.aide.android.model.queuedRoute
import io.aide.android.model.sendMode
import io.aide.android.model.sendWays
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test
import java.io.File

/**
 * 工单 #302: where a message sent while a turn runs goes, chosen per message, as packages/core has it; and what the
 * app reads of it from a real core (steer302-recorded.json, from e2e TestSteerOrQueueThroughRelay; a fresh one from
 * AIDE_ANDROID_STEER_RECORD when set).
 */
class SteerTest {
    @Test fun aChoiceOnlyWhileATurnRunsOnAMachineThatKnowsIt() {
        val s = Session(sessionId = "s1", status = SessionStatus.RUNNING, steer = SteerSupport.YES)
        assertEquals(SendWays.STEER, sendWays(s))
        assertEquals(SendWays.AGENT_CANNOT, sendWays(s.copy(steer = SteerSupport.AGENT_CANNOT)))
        assertEquals(SendWays.OTHERS_TURN, sendWays(s.copy(steer = SteerSupport.OTHERS_TURN)))
        assertNull("an older machine", sendWays(s.copy(steer = "")))
        for (st in listOf(SessionStatus.IDLE, SessionStatus.PREPARING, SessionStatus.WAITING_INPUT)) assertNull(st, sendWays(s.copy(status = st)))
    }

    @Test fun theChoiceIsKeptOverARestartAndSentAsChosen() {
        var st = OutboxCodec.enqueue(OutboxState(), "s1", "a", id = "m1", way = SendWay.QUEUE).first
        st = OutboxCodec.enqueue(st, "s1", "b", id = "m2", way = SendWay.STEER).first
        st = OutboxCodec.enqueue(st, "s1", "c", id = "m3").first
        val file = File.createTempFile("outbox", ".json")
        try {
            OutboxCodec.save(file, OutboxCodec.markSending(st, "m1"))
            val kept = OutboxCodec.recoverOnBoot(OutboxCodec.load(file)).items
            assertEquals(listOf(SendMode.QUEUE, SendMode.STEER, SendMode.UNSPECIFIED), kept.map { sendMode(it.way) })
            // A queue kept by the app from before the choice.
            file.writeText("""{"version":1,"items":[{"id":"m0","sessionId":"s1","clientSeq":1,"text":"old"}]}""")
            assertNull(OutboxCodec.load(file).items.single().way)
        } finally {
            file.delete()
        }
        // Without a choice the request is as it was before there was one.
        assertFalse("mode" in ConnectClient.json.encodeToString(SendMessageRequest.serializer(), SendMessageRequest("s1", "c")))
    }

    @Test fun whatTheCoreSaysOfEachMessage() {
        val queued = session("queued")
        assertEquals(SendWays.STEER, sendWays(queued))
        assertEquals(listOf("say 移动端也改好了"), queued.queuedMessages.map { it.text })
        assertEquals(MessageRoute.QUEUED, queuedRoute(queued, "cmid say 移动端也改好了"))
        assertEquals("", queuedRoute(queued, "cmid say 收到，按钮用深蓝"))
        assertEquals(MessageRoute.STEER_FAILED, session("failed").queuedMessages.single().route)
        assertEquals(SendWays.AGENT_CANNOT, sendWays(session("cannot")))

        val done = Transcript().apply { events("doneEvents").forEach(::add) }.items().filterIsInstance<Item.User>().drop(1)
        assertEquals(
            listOf("say 收到，按钮用深蓝" to MessageRoute.STEERED, "say 链接也是" to MessageRoute.STEERED, "say 移动端也改好了" to MessageRoute.QUEUED),
            done.map { it.text to it.route },
        )
    }

    companion object {
        fun recorded(): JsonObject {
            val fresh = System.getenv("AIDE_ANDROID_STEER_RECORD")?.let(::File)?.takeIf { it.exists() }
            val text = fresh?.readText() ?: SteerTest::class.java.getResource("/steer302-recorded.json")!!.readText()
            return ConnectClient.json.parseToJsonElement(text).jsonObject
        }

        private val doc by lazy { recorded() }

        fun session(key: String): Session = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc[key]!!)

        fun events(key: String): List<SessionEvent> = ConnectClient.json.decodeFromJsonElement(ListSerializer(SessionEvent.serializer()), doc[key]!!)
    }
}
