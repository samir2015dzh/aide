package io.aide.android

import io.aide.android.api.Room
import io.aide.android.model.agentTitle
import io.aide.android.ui.parseSimpleDiffFiles
import io.aide.android.ui.roomLine
import io.aide.android.ui.unquoteGitPath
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

    /** 工单 #316: what git writes for a Chinese name, names with spaces, and lines that start as a file header does. */
    @Test
    fun diffParserReadsQuotedAndSpacedNamesAndCountsByHunk() {
        val diff = listOf(
            "diff --git a/big pic.bin b/big pic.bin", "new file mode 100644", "index 0000000..bdc955b", "Binary files /dev/null and b/big pic.bin differ",
            "diff --git a/my file.md b/my file2.md", "similarity index 100%", "rename from my file.md", "rename to my file2.md",
            "diff --git a/q.sql b/q.sql", "--- a/q.sql", "+++ b/q.sql", "@@ -1,2 +1,2 @@", "--- old comment", " select 1;", "+++i;",
            "diff --git a/my notes.md b/my notes.md", "--- a/my notes.md\t", "+++ b/my notes.md\t", "@@ -1 +1 @@", "-x", "\\ No newline at end of file", "+y",
            """diff --git "a/\350\257\264\346\230\216.md" "b/\350\257\264\346\230\216.md"""", """--- "a/\350\257\264\346\230\216.md"""",
            """+++ "b/\350\257\264\346\230\216.md"""", "@@ -1 +1 @@", "-x", "+y",
            """diff --git "a/\346\227\247.md" "b/\346\227\247.md"""", "deleted file mode 100644", """--- "a/\346\227\247.md"""", "+++ /dev/null", "@@ -1 +0,0 @@", "-x", "",
        ).joinToString("\n")
        assertEquals(
            listOf("big pic.bin +0 -0", "my file2.md +0 -0", "q.sql +1 -1", "my notes.md +1 -1", "说明.md +1 -1", "旧.md +0 -1"),
            parseSimpleDiffFiles(diff).map { "${it.path} +${it.adds} -${it.dels}" },
        )
        assertEquals("a\tb\"c", unquoteGitPath("\"a\\tb\\\"c\""))
        assertEquals("plain", unquoteGitPath("plain"))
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
