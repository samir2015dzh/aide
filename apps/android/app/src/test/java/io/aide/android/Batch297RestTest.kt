package io.aide.android

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.foundation.clickable
import io.aide.android.model.PASTED_TYPE
import io.aide.android.ui.AideTheme
import io.aide.android.ui.DiscardGuard
import io.aide.android.ui.Draft
import io.aide.android.ui.KeptAttachments
import io.aide.android.ui.LocalUnsavedEdits
import io.aide.android.ui.rememberLeaveAll
import java.io.File
import java.nio.file.Files
import java.util.Locale
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * 工单 #297 #40 #41 finished: a notification tapped while a page is being edited asks before it drops the changes, and a
 * box's picked files come back to a page Android made again after it ended Aide in the background.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class Batch297RestTest {
    @get:Rule val rule = createMainThreadComposeRule()

    @Before fun setUp() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size

    /** #40: an edit with changes counts while it has them, and no longer once they are gone or it is closed. */
    @Test fun anEditWithChangesIsKnownWhileItHasThem() {
        val unsaved = mutableStateListOf<Any>()
        var dirty by mutableStateOf(false)
        var shown by mutableStateOf(true)
        rule.setContent {
            AideTheme { CompositionLocalProvider(LocalUnsavedEdits provides unsaved) { if (shown) DiscardGuard(enabled = true, dirty = dirty) {} } }
        }
        rule.waitForIdle()
        assertEquals(0, unsaved.size)
        dirty = true
        rule.waitForIdle()
        assertEquals(1, unsaved.size)
        dirty = false
        rule.waitForIdle()
        assertEquals(0, unsaved.size)
        dirty = true
        rule.waitForIdle()
        shown = false
        rule.waitForIdle()
        assertEquals(0, unsaved.size)
    }

    /** #40: with nothing being edited a notification's page opens at once; with changes, only once they are discarded. */
    @Test fun aNotificationTappedWhileEditingAsksFirst() {
        val unsaved = mutableStateListOf<Any>()
        var dirty by mutableStateOf(false)
        var opened = 0
        rule.setContent {
            AideTheme {
                CompositionLocalProvider(LocalUnsavedEdits provides unsaved) {
                    val leaveAll = rememberLeaveAll()
                    Column {
                        DiscardGuard(enabled = true, dirty = dirty) {}
                        Text("通知", Modifier.testTag("notice").clickable { leaveAll { opened++ } })
                    }
                }
            }
        }
        rule.onNodeWithTag("notice").performClick()
        rule.waitForIdle()
        assertEquals(1, opened)
        assertEquals(0, count("放弃并打开"))

        dirty = true
        rule.waitForIdle()
        rule.onNodeWithTag("notice").performClick()
        rule.waitForIdle()
        assertEquals("not opened while asking", 1, opened)
        rule.onNodeWithText("打开它会离开正在编辑的页面，那里的修改还没有保存。").assertExists()
        rule.onNodeWithText("继续编辑").performClick()
        rule.waitForIdle()
        assertEquals("kept editing: not opened", 1, opened)
        assertEquals(0, count("放弃并打开"))

        rule.onNodeWithTag("notice").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("放弃并打开").performClick()
        rule.waitForIdle()
        assertEquals(2, opened)
    }

    private fun tempDir(): File = Files.createTempDirectory("kept").toFile().also { it.deleteOnExit() }

    /** #41: the box's files as copied come back the same, in order, a long paste with its words; gone ones go. */
    @Test fun aBoxsFilesComeBackFromTheirCopy() {
        val dir = tempDir()
        val pasted = "长文".repeat(4000)
        val files = listOf(
            Draft("报告.pdf", "application/pdf", byteArrayOf(0x25, 0x50, 0x44, 0x46, 0, 1, 2)),
            Draft("粘贴的文字.txt", PASTED_TYPE, pasted.toByteArray(Charsets.UTF_8), pasted = pasted),
            Draft("log.bin", "application/octet-stream", ByteArray(300_000) { (it % 251).toByte() }),
        )
        KeptAttachments.write(dir, "box-r1", files)
        val back = KeptAttachments.read(dir, "box-r1")
        assertEquals(files.map { it.id }, back.map { it.id })
        assertEquals(files.map { it.name }, back.map { it.name })
        assertEquals(files.map { it.type }, back.map { it.type })
        files.zip(back).forEach { (a, b) -> assertArrayEquals(a.bytes, b.bytes) }
        assertNull(back[0].pasted)
        assertEquals(pasted, back[1].pasted)

        KeptAttachments.write(dir, "box-r1", files.drop(1))
        assertFalse(File(File(dir, "box-r1"), files[0].id + ".bin").exists())
        assertEquals(files.drop(1).map { it.id }, KeptAttachments.read(dir, "box-r1").map { it.id })

        KeptAttachments.write(dir, "box-r1", emptyList())
        assertFalse(File(dir, "box-r1").exists())
        assertEquals(emptyList<Draft>(), KeptAttachments.read(dir, "box-r1"))
        assertEquals("no copy at all", emptyList<Draft>(), KeptAttachments.read(dir, "box-rnone"))
    }

    /** #41: the copy stays while the page is made again, and goes when the box is left; old ones are cleared away. */
    @Test fun aBoxsCopyGoesWithTheBoxLeftNotRemade() {
        val dir = tempDir()
        val f = listOf(Draft("a.txt", "text/plain", "a".toByteArray()))
        KeptAttachments.write(dir, "box-r2", f)
        KeptAttachments.of("box-r2")
        KeptAttachments.left("box-r2", remade = true, dir = dir)
        assertTrue(File(dir, "box-r2").exists())
        KeptAttachments.left("box-r2", remade = false, dir = dir)
        assertFalse(File(dir, "box-r2").exists())

        KeptAttachments.write(dir, "old-r", f)
        KeptAttachments.write(dir, "new-r", f)
        val now = System.currentTimeMillis()
        File(dir, "old-r").setLastModified(now - 2 * 24 * 60 * 60 * 1000L)
        KeptAttachments.sweep(dir, now)
        assertFalse(File(dir, "old-r").exists())
        assertTrue(File(dir, "new-r").exists())
    }
}
