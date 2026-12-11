package io.aide.android

import io.aide.android.api.AgentStatus
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.model.ConnState
import io.aide.android.model.machineConnections
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Before
import org.junit.Test
import java.time.Instant
import java.util.Locale

/** UI 普查: an agent never checked has no "last checked" to tell: never 「上次检测是从未检测」. */
class NeverCheckedTest {
    private val now = Instant.parse("2026-11-22T10:00:00Z")

    @Before
    fun chinese() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    private fun lacks(online: Boolean): String? {
        val m = Machine("m1", "work-pc", online = online, status = MachineStatus(agents = listOf(AgentStatus("codex", available = true, loggedIn = true, version = "0.61.0", checkedAt = ""))))
        val r = machineConnections(m, now).rows.single()
        assertEquals(ConnState.UNKNOWN, r.state)
        return r.lacks
    }

    @Test
    fun neverCheckedSaysSoInItsOwnSentence() {
        val reachable = lacks(online = true)!!
        val away = lacks(online = false)!!
        assertEquals("还没检测过：「可以用 · 0.61.0」没确认过", reachable)
        assertEquals("机器暂时连不上，也还没检测过：「可以用 · 0.61.0」没确认过", away)
        for (s in listOf(reachable, away)) assertFalse(s, s.contains("上次检测是") || s.contains("从未检测"))
    }
}
