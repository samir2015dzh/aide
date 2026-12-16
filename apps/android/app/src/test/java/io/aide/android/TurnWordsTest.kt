package io.aide.android

import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.onAllNodesWithText
import androidx.test.core.app.ApplicationProvider
import io.aide.android.model.Deliverable
import io.aide.android.model.Item
import io.aide.android.model.TurnText
import io.aide.android.model.deliverableFile
import io.aide.android.model.replyDeliverables
import io.aide.android.model.turnCopyText
import io.aide.android.model.turnTexts
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ItemView
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * 工单 #248, as the desktop has it (packages/core steps.ts / deliverables.ts): a finished turn's words, its question and
 * whole reply, copy at once; what its reply hands over shows as tags under it.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w360dp-h800dp-port-xxhdpi")
class TurnWordsTest {
    @get:Rule val rule = createComposeRule()

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
    }

    private fun clip(): String {
        val cm = ApplicationProvider.getApplicationContext<Context>().getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        return cm.primaryClip?.getItemAt(0)?.text?.toString().orEmpty()
    }

    @Test fun aTurnIsItsMessagesAndItsWholeReplyByItsLastWords() {
        val items = listOf(
            Item.User("e2", "先写文件", turn = 1),
            Item.Agent("e3", "好的\n", turnId = "t1"),
            Item.Tools("e4", emptyList()),
            Item.User("e5", "顺便加测试", turn = 1),
            Item.Agent("e6", "\n写好了", turnId = "t1"),
            Item.User("e8", "再跑一次", turn = 2),
            Item.Agent("e9", "在跑", turnId = "t2"),
        )
        assertEquals(mapOf("e6" to TurnText("先写文件\n\n顺便加测试", "好的\n\n写好了")), turnTexts(items, running = true))
        val all = turnTexts(items, running = false)
        assertEquals(TurnText("再跑一次", "在跑"), all["e9"])
        assertEquals("提问：\n\n再跑一次\n\n回答：\n\n在跑", turnCopyText(all["e9"]!!, "提问：", "回答："))
        // A rollback or a failure ends a turn; a turn without words has none.
        val cut = turnTexts(listOf(Item.User("e1", "a", turn = 1), Item.Agent("e2", "b", turnId = "t1"), Item.Rollback("e3", 0, 1), Item.User("e4", "c", turn = 1)), running = false)
        assertEquals(mapOf("e2" to TurnText("a", "b")), cut)
    }

    @Test fun deliverablesAreTheFilesAndPagesLinkedOnly() {
        val reply = "好了：[方案](docs/plan.md)、[原型](</tmp/out dir/demo.html>)，PR 见 [#12](https://example.com/org/repo/pull/12)。\n" +
            "![图](shot.png) 改了 [main.ts](src/main.ts)、[这行](src/a.go#L12)，`[x](y.md)`，[AGENTS.md](AGENTS.md)，再看 [方案](docs/plan.md)。\n```\n[块](inside.md)\n```"
        assertEquals(
            listOf(
                Deliverable(Deliverable.Kind.FILE, "docs/plan.md", "plan.md"),
                Deliverable(Deliverable.Kind.FILE, "/tmp/out dir/demo.html", "demo.html"),
                Deliverable(Deliverable.Kind.LINK, "https://example.com/org/repo/pull/12", "#12"),
            ),
            replyDeliverables(reply),
        )
        assertEquals("package", deliverableFile("build/app-release.apk"))
        assertNull(deliverableFile("README.md"))
    }

    @Test fun underAFinishedTurnsReplyItsTagsAndCopyTurn() {
        val said = mutableListOf<String>()
        val reply = "都好了：[方案](docs/plan.md)，PR 见 [#12](https://example.com/org/repo/pull/12)。"
        rule.setContent {
            AideTheme {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    ItemView(Item.Agent("e9", reply, turnId = "t1"), turn = TurnText("先写文件", "好的\n\n$reply"), say = { said += it })
                }
            }
        }
        rule.onNodeWithContentDescription("这一轮交付的文件和链接").assertExists()
        rule.onNodeWithText("#12").assertExists()
        rule.onNodeWithText("plan.md").performClick()
        assertEquals("docs/plan.md", clip())
        assertEquals("已拷贝路径：docs/plan.md", said.last())

        // Copy and Copy Turn are not under it (所有者 2026-12-16: 「收进长按菜单吧」), but on a long press of it.
        rule.onNodeWithText("拷贝整轮").assertDoesNotExist()
        rule.onNodeWithText("拷贝").assertDoesNotExist()
        rule.onNodeWithText("都好了", substring = true).performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("拷贝整轮").performClick()
        rule.waitForIdle()
        assertEquals("提问：\n\n先写文件\n\n回答：\n\n好的\n\n$reply", clip())
        assertEquals("已拷贝这一轮的提问和回答", said.last())
        rule.onNodeWithText("拷贝整轮").assertDoesNotExist() // the menu closed as it acted
        rule.onNodeWithText("都好了", substring = true).performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("拷贝").performClick()
        assertEquals("好的\n\n$reply", clip())
        // Select Text: the words in a sheet, to select a part of.
        rule.onNodeWithText("都好了", substring = true).performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("选择文字").performClick()
        rule.waitForIdle()
        assertEquals(2, rule.onAllNodesWithText("都好了", substring = true).fetchSemanticsNodes().size)
    }

    @Test fun aReplyThatEndsNoFinishedTurnHasNeither() {
        rule.setContent { AideTheme { Surface { ItemView(Item.Agent("e3", "还在写 [方案](docs/plan.md)", turnId = "t1")) } } }
        rule.onNodeWithText("plan.md").assertDoesNotExist()
        // Its long press copies it, but no turn: no Copy Turn.
        rule.onNodeWithText("还在写", substring = true).performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("拷贝").assertExists()
        rule.onNodeWithText("拷贝整轮").assertDoesNotExist()
    }

    // The owner's message: Copy, Edit & Branch and Branch here on a long press, nothing under it (所有者 2026-12-16).
    @Test fun theOwnersMessageHasItsActionsOnALongPress() {
        var edited = ""
        var branched = false
        rule.setContent {
            AideTheme {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    ItemView(Item.User("u1", "把登录页改一下"), onBranchHere = { branched = true }, onEditAndBranch = { edited = it })
                }
            }
        }
        rule.onNodeWithText("原位编辑").assertDoesNotExist()
        rule.onNodeWithText("从此轮分支").assertDoesNotExist()
        rule.onNodeWithText("把登录页改一下").performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("拷贝").assertExists()
        rule.onNodeWithText("选择文字").assertExists()
        rule.onNodeWithText("从此轮分支").performClick()
        rule.waitForIdle()
        assertEquals(true, branched)
        rule.onNodeWithText("把登录页改一下").performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("拷贝").performClick()
        assertEquals("把登录页改一下", clip())
        rule.onNodeWithText("把登录页改一下").performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("原位编辑").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("在新分支重发").assertExists()
        assertEquals("", edited)
    }
}
