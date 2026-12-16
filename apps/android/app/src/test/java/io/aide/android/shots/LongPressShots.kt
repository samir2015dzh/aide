package io.aide.android.shots

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.ExperimentalRoborazziApi
import com.github.takahirom.roborazzi.captureScreenRoboImage
import io.aide.android.createMainThreadComposeRule
import io.aide.android.model.Item
import io.aide.android.model.TurnText
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ItemView
import java.util.Locale
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** 所有者 2026-12-16 「收进长按菜单吧」: a turn with nothing under its messages, and a reply's long-press menu. */
@OptIn(ExperimentalRoborazziApi::class)
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h700dp-port-notnight-xxhdpi")
class LongPressShots {
    @get:Rule val rule = createMainThreadComposeRule()

    @Test fun longPressMenu() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        val reply = "找到了：滑动时脉动动画还在跑，每帧都触发整列重组。改成滑动时暂停，帧率回到 60。"
        rule.setContent {
            AideTheme {
                Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background).padding(vertical = 16.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    ItemView(Item.User("u1", "机器页上下滑动掉帧，查一下原因"), onBranchHere = {}, onEditAndBranch = {})
                    ItemView(Item.Agent("a1", reply, turnId = "t1"), turn = TurnText("机器页上下滑动掉帧，查一下原因", reply))
                    ItemView(Item.User("u2", "好，顺便把列表页也查一遍"), onBranchHere = {}, onEditAndBranch = {})
                    ItemView(Item.Agent("a2", "列表页没有这个问题：它的行里没有动画。", turnId = "t2"), turn = TurnText("好，顺便把列表页也查一遍", "列表页没有这个问题：它的行里没有动画。"))
                }
            }
        }
        rule.waitForIdle()
        captureScreenRoboImage("build/outputs/roborazzi/longpress-none.png")
        rule.onNodeWithText("找到了", substring = true).performTouchInput { longClick(center) }
        rule.waitForIdle()
        rule.mainClock.advanceTimeBy(1_000)
        org.robolectric.shadows.ShadowLooper.idleMainLooper()
        captureScreenRoboImage("build/outputs/roborazzi/longpress-menu.png")
    }
}
