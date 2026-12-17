package io.aide.android.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import kotlin.math.sign

/**
 * A long session's top bar, folded to its NavBar row as the owner scrolls the conversation down, and back as they
 * scroll it up or reach its top (工单 #295 条目 4). It goes by what the list did scroll ([onPostScroll]'s consumed), not
 * the finger: a list too short to scroll, or a drag at its end, folds nothing; and the page following the end by
 * itself (no gesture, no nested scroll) neither. [distance] is how far one way it takes, in px, so a jitter does not.
 */
class TopBarCollapse(private val distance: Float) : NestedScrollConnection {
    var collapsed by mutableStateOf(false)
        private set
    private var run = 0f

    override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
        val dy = consumed.y
        if (dy == 0f) return Offset.Zero
        run = if (sign(dy) == sign(run)) run + dy else dy
        // dy < 0: the content moved up, the owner reading on down.
        if (run <= -distance) collapsed = true else if (run >= distance) collapsed = false
        return Offset.Zero
    }

    /** At the top of the conversation: unfolded. */
    fun expand() {
        collapsed = false
        run = 0f
    }
}
