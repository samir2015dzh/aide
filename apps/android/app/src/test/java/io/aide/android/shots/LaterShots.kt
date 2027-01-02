package io.aide.android.shots

import io.aide.android.LaterUiTest
import org.robolectric.annotation.Config

/** LaterUiTest's pictures (-Pshots): 稍后再看 in the menu, on Home and on the page. */
class LaterShots : LaterUiTest()

@Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi")
class LaterDarkShots : LaterUiTest() {
    override val look = "dark"
}
