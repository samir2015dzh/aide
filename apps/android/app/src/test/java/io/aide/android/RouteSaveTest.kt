package io.aide.android

import io.aide.android.api.Persona
import io.aide.android.ui.Route
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Test

/** 工单 #288 (#2): every page over the tabs survives being written down and read back, so a rotation keeps it. */
class RouteSaveTest {
    private val json = Json { ignoreUnknownKeys = true }

    @Test fun everyRouteReadsBackAsItWasWritten() {
        val routes = listOf(
            Route.Session("s1", initialTurn = 3, initialSeq = 42),
            Route.Bot("claude@m1"),
            Route.BotSettings("claude@m1"),
            Route.EditContact(Persona()),
            Route.Room("m1", "r1"),
            Route.NewRoom,
            Route.DSHSession(io.aide.android.api.DSHSessionEntry(machineId = "m1")),
            Route.ClaudeSession(io.aide.android.api.ClaudeSessionEntry(machineId = "m1")),
        )
        for (r in routes) assertEquals(r, json.decodeFromString(Route.serializer(), json.encodeToString(Route.serializer(), r)))
    }
}
