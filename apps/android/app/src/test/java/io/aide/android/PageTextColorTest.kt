package io.aide.android

import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.junit4.createComposeRule
import io.aide.android.ui.AideTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * The tabs' text on the page (2026-12-11, the owner's phone): Root's Scaffold has no colour of its own, over the mica,
 * so it gives its content no text colour. Text with none of its own is the theme's page text colour, light on the dark
 * page and dark on the light one, never Compose's default black.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class PageTextColorTest {
    @get:Rule val rule = createComposeRule()

    private fun textColorOnThePage(): Pair<Color, Color> {
        var text = Color.Unspecified
        var page = Color.Unspecified
        rule.setContent {
            AideTheme {
                Scaffold(containerColor = Color.Transparent) {
                    text = LocalContentColor.current
                    page = MaterialTheme.colorScheme.onBackground
                }
            }
        }
        rule.waitForIdle()
        return text to page
    }

    @Test @Config(qualifiers = "night") fun darkPageTextIsLight() {
        val (text, page) = textColorOnThePage()
        assertEquals(page, text)
        assertNotEquals(Color.Black, text)
    }

    @Test @Config(qualifiers = "notnight") fun lightPageTextIsTheThemes() {
        val (text, page) = textColorOnThePage()
        assertEquals(page, text)
    }
}
