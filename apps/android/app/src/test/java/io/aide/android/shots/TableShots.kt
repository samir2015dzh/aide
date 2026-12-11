package io.aide.android.shots

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.ui.AideTheme
import io.aide.android.ui.MarkdownText
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.util.Locale

/**
 * 工单 #271: the answer in the owner's screenshot (a two-column 出处 / 原文 table whose links point at files on the
 * machine), as the conversation shows it, light and dark; and a table too wide for the phone, with its hint.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class TableShots {
    @get:Rule val rule = createComposeRule()

    @Before fun setUp() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    private val answer = """
        有出处，而且不止一处，资料里现成的：

        | 出处 | 原文 |
        | --- | --- |
        | [产品手册.pdf](D:\Docs\2026\Reports\产品手册.pdf) 第 9—10 页 | “发版前要把单元测试、端到端测试和人工走查都跑一遍，任何一项没过都不发；发版说明写清楚改了什么、为什么改、怎么回滚，值班的人拿到就能接手处理问题。” |
        | [季度复盘汇编（第一期）](D:\Docs\2026\Reports\季度复盘汇编（第一期）.pdf) 第 23 页 | “各小组先对齐目标再分工，跨组的问题当天说清楚，不要各自为战。要善于‘排优先级’，不能只顾眼前……防止重复劳动、互相等待。” |
        | [季度复盘汇编（第三期）](D:\Docs\2026\Reports\季度复盘汇编（第三期）.pdf)（性能部分） | “先量再改，用数据说话，挑最值得做的那一项，因地制宜、分步推进。” |
        | [新人上手指南](D:\Docs\2026\Reports\新人上手指南.pdf) | “形成全组‘一起推’的强大合力。” |

        季度复盘第 1 条写的“对‘先量再改’理解不深、跨组协同意识不强”，来源不是网上文章。
    """.trimIndent()

    private val wide = "| " + (1..7).joinToString(" | ") { "第${it}列" } + " |\n|" + " --- |".repeat(7) + "\n" +
        (1..3).joinToString("\n") { r -> "| " + (1..7).joinToString(" | ") { c -> "第${r}行第${c}格的内容" } + " |" }

    private fun shot(name: String, text: String) {
        rule.setContent {
            AideTheme {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    MarkdownText(text, Modifier.padding(horizontal = 16.dp, vertical = 12.dp))
                }
            }
        }
        rule.waitForIdle()
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    }

    @Test fun table() = shot("271-table", answer)

    @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi")
    @Test fun tableDark() = shot("271-table-dark", answer)

    @Test fun wideTable() = shot("271-table-wide", wide)
}
