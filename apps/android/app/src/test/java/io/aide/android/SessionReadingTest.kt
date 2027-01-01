package io.aide.android

import io.aide.android.api.ConnectClient
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.model.NewPart
import io.aide.android.model.Transcript
import io.aide.android.model.findHits
import io.aide.android.model.findWords
import io.aide.android.model.instant
import io.aide.android.model.newSince
import io.aide.android.model.nextAsking
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Test
import java.io.File

/**
 * What a session's page goes by, on what a real core and machine told the phone (the e2e test TestAndroidSessionReading,
 * recorded with AIDE_ANDROID_READING_RECORD; session-reading-recorded.json is one run's).
 */
class SessionReadingTest {
    private val doc = ConnectClient.json.parseToJsonElement(
        System.getenv("AIDE_ANDROID_READING_RECORD")?.let { File(it).readText() }
            ?: javaClass.classLoader!!.getResource("session-reading-recorded.json")!!.readText(),
    ).jsonObject
    private val session = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc.getValue("session"))
    private val events = ConnectClient.json.decodeFromJsonElement(ListSerializer(SessionEvent.serializer()), doc.getValue("events"))
    private val rows = Transcript().also { t -> events.forEach(t::add) }.stored()
    private val visit = instant(events.last().ts).plusSeconds(1)

    @Test fun whatIsNewStartsAfterTheTurnSeen() {
        val part = newSince(events, true, rows, 0, session.seen!!.turns, visit)
        val ended = events.single { it.turnCompleted?.turn == 1 }.seq
        assertEquals(rows.first { it.key.removePrefix("e").toLong() > ended }.key, part.key)
        // Only the last of it read: back to the turn seen first.
        assertEquals(NewPart(readBack = true), newSince(events.takeLast(2), false, rows, 0, 1, visit))
        // Never opened: nothing is.
        assertEquals(NewPart(), newSince(events, true, rows, 0, 0, visit))
    }

    @Test fun whatWasSaidIsFoundInBothTurns() {
        val said = events.filter { it.userMessage != null || it.agentMessage != null }.map { "e${it.seq}" }
        assertEquals(4, said.size)
        assertEquals(said, findHits(rows, findWords("JITTER")).map { it.key })
    }

    @Test fun answeredTheOtherOneIsNext() {
        val sessions = ConnectClient.json.decodeFromJsonElement(ListSerializer(Session.serializer()), doc.getValue("sessions"))
        fun id(name: String) = doc.getValue(name).jsonPrimitive.content
        assertEquals(id("next"), nextAsking(sessions, id("answered"))?.sessionId)
        assertEquals(null, nextAsking(sessions, id("next")))
    }
}
