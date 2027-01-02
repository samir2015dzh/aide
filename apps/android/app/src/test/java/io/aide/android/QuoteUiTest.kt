package io.aide.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.widget.Magnifier
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuItem
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuSession
import androidx.compose.foundation.text.contextmenu.provider.LocalTextContextMenuToolbarProvider
import androidx.compose.foundation.text.contextmenu.provider.TextContextMenuDataProvider
import androidx.compose.foundation.text.contextmenu.provider.TextContextMenuProvider
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.ui.AideTheme
import io.aide.android.ui.QuoteKey
import io.aide.android.ui.SessionPage
import kotlinx.coroutines.awaitCancellation
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import java.util.Locale

/** The glass over words being selected copies the screen's pixels, which Robolectric has none of. */
@Implements(Magnifier::class)
class NoMagnifier {
    @Implementation fun show(x: Float, y: Float) = Unit
    @Implementation fun show(x: Float, y: Float, glassX: Float, glassY: Float) = Unit
    @Implementation fun update() = Unit
    @Implementation fun dismiss() = Unit
}

/** 「引用」 on an agent's reply: from its long-press menu, and a part of it from 「选择文字」. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi", shadows = [NoMagnifier::class])
open class QuoteUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private lateinit var on: SessionOnPage
    private val clipboard by lazy { ApplicationProvider.getApplicationContext<Context>().getSystemService(ClipboardManager::class.java) }
    /** The menu shown over selected text: the system draws it, which Robolectric has none of. */
    private val menu = mutableListOf<TextContextMenuDataProvider>()
    private val toolbar = object : TextContextMenuProvider {
        override suspend fun showTextContextMenu(dataProvider: TextContextMenuDataProvider) {
            menu += dataProvider
            try { awaitCancellation() } finally { menu -= dataProvider }
        }
    }

    @Before fun setUp() { Locale.setDefault(Locale.SIMPLIFIED_CHINESE); on = SessionOnPage() }
    @After fun tearDown() = on.close()

    private fun open(createdBy: String = "owner", reply: String = "先**翻倍**间隔\n\n再加抖动") {
        on.asks("重试怎么做")
        on.says(reply)
        on.ends(1)
        on.world(createdBy)
        rule.setContent { CompositionLocalProvider(LocalTextContextMenuToolbarProvider provides toolbar) { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(on.model, "s1", back = {}) } } } }
        rule.waitUntil(15_000) { rule.waitForIdle(); count("重试怎么做") > 0 }
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun box() = rule.onNode(hasSetTextAction())
    private fun words() = box().fetchSemanticsNode().config[SemanticsProperties.EditableText].text
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    private fun hold(text: String) { rule.onAllNodesWithText(text).onLast().performTouchInput { longClick() }; rule.waitForIdle() }

    @Test fun aReplyAfterWhatIsWritten() {
        open()
        box().performTextReplacement("这里不对：")
        hold("再加抖动")
        rule.onNodeWithText("引用").performClick()
        rule.waitForIdle()
        assertEquals("这里不对：\n\n> 先**翻倍**间隔\n>\n> 再加抖动\n\n", words())
        // The cursor is after it, to go on from.
        box().assertIsFocused()
        box().performTextInput("为什么？")
        assertEquals("这里不对：\n\n> 先**翻倍**间隔\n>\n> 再加抖动\n\n为什么？", words())
        shot("quote-light")
    }

    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi") fun aPartOfIt() {
        clipboard.setPrimaryClip(ClipData.newPlainText("", "拷贝过的"))
        open(reply = "retry, then jitter")
        hold("retry, then jitter")
        rule.onNodeWithText("选择文字").performClick()
        rule.waitForIdle()
        // A long press selects the word under it.
        val sheet = rule.onNodeWithText("选择文字").fetchSemanticsNode().root
        val inSheet = rule.onAllNodesWithText("retry, then jitter").fetchSemanticsNodes().indexOfFirst { it.root == sheet }
        rule.onAllNodesWithText("retry, then jitter")[inSheet].performTouchInput { longClick(Offset(4f, height / 2f)) }
        // The menu comes once the system looked at the words, on a thread of its own.
        rule.waitUntil(15_000) { rule.waitForIdle(); menu.isNotEmpty() }
        val data = menu.single().data()
        rule.runOnUiThread { (data.components.single { it.key == QuoteKey } as TextContextMenuItem).onClick(object : TextContextMenuSession { override fun close() = Unit }) }
        rule.waitForIdle()
        assertEquals("> retry\n\n", words())
        box().assertIsFocused()
        // What was copied before is still there to paste.
        assertEquals("拷贝过的", clipboard.primaryClip?.getItemAt(0)?.text?.toString())
        shot("quote-dark")
    }

    @Test fun notWhereNothingCanBeSent() {
        open(createdBy = "c_muse")
        hold("再加抖动")
        assertEquals(1, count("选择文字"))
        assertEquals(0, count("引用"))
    }
}
