package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.Instant
import java.util.Locale

/** 「从这里开始是新的」 on a session's page: where it stands, and where the page opens. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
open class NewSinceUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private lateinit var on: SessionOnPage
    /** The page's visit; 0: elsewhere. */
    private var visit by mutableIntStateOf(1)
    private var visits = 1
    private val line = "从这里开始是新的"

    @Before fun setUp() { Locale.setDefault(Locale.SIMPLIFIED_CHINESE); on = SessionOnPage() }
    @After fun tearDown() = on.close()

    private fun turn(n: Int) { on.asks("第 $n 轮：看看第 $n 个模块"); on.says("答复 $n：没有问题。"); on.ends(n) }
    private fun open() {
        on.world()
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { if (visit > 0) key(visit) { SessionPage(on.model, "s1", back = {}) } } } }
        rule.waitForIdle()
    }
    /** Gone from the page: what comes now is not seen. */
    private fun leave() { rule.runOnUiThread { visit = 0 }; rule.waitForIdle() }
    private fun again() { rule.runOnUiThread { visit = ++visits }; rule.waitForIdle() }
    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun awaitShown(text: String) = rule.waitUntil(20_000) { rule.mainClock.advanceTimeBy(300); rule.waitForIdle(); count(text) > 0 }
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    /** A good while of the page's own clock: what was to come has. */
    private fun settle() { repeat(10) { rule.mainClock.advanceTimeBy(300); rule.waitForIdle(); Thread.sleep(30) } }

    private fun muchNew(name: String) {
        for (n in 1..10) turn(n)
        open()
        awaitShown("答复 10：")
        settle()
        assertEquals("never opened before", 0, count(line))
        leave()
        // The agent went on by itself, more than a screen.
        for (n in 1..30) on.says("后来 $n：又看了一遍，顺手把这一处也改了。")
        again()
        awaitShown(line)
        settle()
        rule.onNodeWithText("后来 1：", substring = true).assertIsDisplayed()
        assertTrue("it opens there", rule.onNodeWithText(line).getUnclippedBoundsInRoot().top < 200.dp)
        assertEquals(0, count("后来 30"))
        shot("new-since-$name")
        leave()
        // Read now.
        again()
        awaitShown("后来 30")
        settle()
        assertEquals(0, count(line))
    }

    @Test fun moreThanAScreenItOpensThere() = muchNew("light")
    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi") fun inTheDark() = muchNew("dark")

    @Test fun lessItOpensAtTheEnd() {
        for (n in 1..20) turn(n)
        open()
        awaitShown("答复 20：")
        leave()
        on.says("后来：都好了。")
        again()
        awaitShown("后来：都好了。")
        settle()
        rule.onNodeWithText(line).assertIsDisplayed()
        rule.onNodeWithText("后来：都好了。").assertIsDisplayed()
        assertEquals("at the end", 0, count("回到底部"))
        shot("new-since-few")
    }

    @Test fun notMyOwnMessageNorWhatComesWhileILook() {
        for (n in 1..20) turn(n)
        open()
        awaitShown("答复 20：")
        leave()
        on.asks("从电脑上问的")
        again()
        awaitShown("从电脑上问的")
        settle()
        assertEquals(0, count(line))
        on.says("这就来。", at = Instant.now().plusSeconds(1))
        rule.waitUntil(20_000) { rule.mainClock.advanceTimeBy(500); rule.waitForIdle(); count("这就来。") > 0 }
        settle()
        assertEquals(0, count(line))
    }

    @Test fun aLongWhileAwayItReadsBackToIt() {
        for (n in 1..20) turn(n)
        open()
        awaitShown("答复 20：")
        leave()
        for (n in 1..500) on.says("后来 $n：又看了一遍。")
        on.world()
        again()
        rule.waitUntil(30_000) { rule.mainClock.advanceTimeBy(300); rule.waitForIdle(); count(line) > 0 }
        settle()
        rule.onNodeWithText("后来 1：又看了一遍。").assertIsDisplayed()
        assertTrue(on.earlier.isNotEmpty())
    }
}
