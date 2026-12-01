package io.aide.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import io.aide.android.api.Machine
import io.aide.android.api.Room
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.MachineFilter
import io.aide.android.ui.machineCounts
import io.aide.android.ui.shownRooms
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Locale

/**
 * 工单 #221: the home page's machine filter counts the sessions its list shows — an archived one on no machine and not
 * in 全部 — so archiving one takes one off its machine and off 全部 at once, and bringing it back puts it back. A bot's
 * direct conversations are counted the same way: the open ones; the archived say theirs under 已归档.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class ArchivedCountsTest {
    @get:Rule val rule = createComposeRule()

    private fun s(id: String, machine: String, status: String = SessionStatus.IDLE) =
        Session(sessionId = id, machineId = machine, projectId = "aide", agent = "claude", status = status, createdBy = "owner", title = id, updatedAt = "2026-12-01T01:00:00Z")

    private val machines = listOf(Machine(machineId = "m1", machineName = "work-pc", online = true), Machine(machineId = "m2", machineName = "home-pc", online = true))
    private val sessions = listOf(s("a", "m1"), s("b", "m1", SessionStatus.RUNNING), s("c", "m1", SessionStatus.ARCHIVED), s("d", "m1", SessionStatus.ARCHIVED), s("e", "m2"))

    @Before fun setUp() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    @Test fun countsLeaveTheArchivedOut() {
        val (all, by) = machineCounts(sessions)
        assertEquals(3, all)
        assertEquals(mapOf("m1" to 2, "m2" to 1), by)
        assertEquals(0 to emptyMap<String, Int>(), machineCounts(listOf(s("x", "m1", SessionStatus.ARCHIVED))))
    }

    @Test fun archivingOneTakesItOffItsMachineAndAll() {
        var world by mutableStateOf(World(machines = machines, sessions = sessions.associateBy { it.sessionId }))
        rule.setContent { AideTheme { MachineFilter(world, null) {} } }
        rule.onNodeWithText("全部  3").assertExists()
        rule.onNodeWithText("work-pc  2").assertExists()
        rule.onNodeWithText("home-pc  1").assertExists()

        world = world.copy(sessions = world.sessions + ("a" to sessions[0].copy(status = SessionStatus.ARCHIVED)))
        rule.onNodeWithText("全部  2").assertExists()
        rule.onNodeWithText("work-pc  1").assertExists()
        rule.onNodeWithText("home-pc  1").assertExists()

        world = world.copy(sessions = world.sessions + ("a" to sessions[0]))
        rule.onNodeWithText("全部  3").assertExists()
        rule.onNodeWithText("work-pc  2").assertExists()
    }

    @Test fun aBotsConversationsCountTheOpenOnes() {
        val rooms = listOf(
            Room(roomId = "r1", direct = true), Room(roomId = "r2", direct = true, archived = true),
            Room(roomId = "r3", direct = true), Room(roomId = "r4", direct = true, archived = true),
        )
        assertEquals(2, shownRooms(rooms, emptyMap()).count { !it.archived })
        // Archived here, brought back here, deleted here: so at once.
        val put = mapOf("r1" to "archived", "r2" to "open", "r4" to "deleted")
        val shown = shownRooms(rooms, put)
        assertEquals(listOf("r1", "r2", "r3"), shown.map { it.roomId })
        assertEquals(listOf("r2", "r3"), shown.filter { !it.archived }.map { it.roomId })
    }
}
