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
        有出处，而且不止一处，学习资料里现成的：

        | 出处 | 原文 |
        | --- | --- |
        | [安全工作专题学习资料.pdf](D:\党务\2026年度\资料\安全工作专题学习资料.pdf) 第 9—10 页 | “要坚持全国一盘棋、上下一条心、拧成一股绳，通过抓好一地一域的安全为国家整体安全创造条件，通过及时有效解决一个个具体问题为国家长治久安筑牢根基。” |
        | [学习材料汇编（第一期）](D:\党务\2026年度\资料\2026年度党支部学习材料汇编（第一期）.pdf) 第 23 页 | “各地区各部门要坚持全国一盘棋，自觉在大局下行动，下好全国一盘棋。要善于‘弹钢琴’，不能忘记整体……防止本位主义、地方保护主义。” |
        | [学习材料汇编（第三期）](D:\党务\2026年度\资料\2026年度党支部学习材料汇编（第三期）.pdf)（未来产业部分） | “引导各地牢固树立和践行正确政绩观，坚持全国一盘棋，因地制宜、错位发展。” |
        | [形势任务教育宣传提纲](D:\党务\2026年度\资料\长动集团2026年形式任务教育宣传提纲.pdf) | “形成全院‘一盘棋’的强大合力。” |

        年度总结第 1 条写的“对‘全国一盘棋’思想理解不深、主动服务协同意识不强”，来源不是网上文章。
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
