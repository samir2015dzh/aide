package io.aide.android

import io.aide.android.api.Room
import io.aide.android.model.agentTitle
import io.aide.android.ui.parseSimpleDiffFiles
import io.aide.android.ui.roomLine
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class Batch253To269Test {
    @Before
    fun zh() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
    }

    @Test
    fun diffParserSplitsFilesAndCountsChanges() {
        val diff = """
            diff --git a/src/a.kt b/src/a.kt
            --- a/src/a.kt
            +++ b/src/a.kt
            @@ -1,2 +1,3 @@
             fun a() {
            -    println("old")
            +    println("new")
            +    println("more")
             }
            diff --git a/README.md b/README.md
            --- a/README.md
            +++ b/README.md
            @@ -1 +1 @@
            -old
            +new
        """.trimIndent()
        val files = parseSimpleDiffFiles(diff)
        assertEquals(2, files.size)
        assertEquals("src/a.kt", files[0].path)
        assertEquals(2, files[0].adds)
        assertEquals(1, files[0].dels)
        assertEquals("README.md", files[1].path)
        assertEquals(1, files[1].adds)
        assertEquals(1, files[1].dels)
    }

    @Test
    fun roomLineSupportsPausedState() {
        val paused = Room(roomId = "r1", name = "评审", mode = "ROOM_MODE_ROUNDTABLE", run = "ROOM_RUN_PAUSED")
        assertEquals("已暂停", roomLine(paused))
    }

    @Test
    fun expandedEnginesHaveDisplayTitles() {
        val expected = mapOf(
            "pi" to "Pi",
            "omp" to "oh-my-pi",
            "kimi" to "Kimi Code",
            "cursor" to "Cursor CLI",
            "opencode" to "OpenCode",
            "gemini" to "Gemini CLI",
            "zcode" to "ZCode",
            "kiro" to "Kiro CLI",
            "qoder" to "Qoder",
            "qodercn" to "Qoder CN",
            "mcode" to "MiniMax Code",
        )
        expected.forEach { (id, title) ->
            assertEquals(title, agentTitle(id))
            assertTrue(agentTitle(id).isNotBlank())
        }
    }
}
