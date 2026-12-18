package io.aide.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.compose.runtime.staticCompositionLocalOf

/**
 * The edits with unsaved changes on the pages shown now, one entry for each [DiscardGuard] that has some (工单 #297
 * #40): what leaves every page at once (a notification tapped) asks first while there is any, as back does.
 */
val LocalUnsavedEdits = staticCompositionLocalOf<SnapshotStateList<Any>?> { null }

/**
 * Back, while something is being edited (工单 #288): it leaves the editing, not the page, and when there are changes it
 * asks first, so a slip of the back gesture never throws away what was typed. [leave] is what back does once allowed
 * (close the editor, or pop the page). What it returns does the same for a page's own back button.
 */
@Composable
fun DiscardGuard(enabled: Boolean, dirty: Boolean, leave: () -> Unit): () -> Unit {
    var asking by remember { mutableStateOf(false) }
    val tryLeave = { if (dirty) asking = true else leave() }
    val unsaved = LocalUnsavedEdits.current
    val me = remember { Any() }
    DisposableEffect(unsaved, enabled && dirty) {
        if (enabled && dirty) unsaved?.add(me)
        onDispose { unsaved?.remove(me) }
    }
    BackHandler(enabled = enabled) { tryLeave() }
    if (asking) {
        IosAlert(
            onDismissRequest = { asking = false },
            title = t("Discard changes?", "放弃修改？"),
            message = t("What you changed here hasn't been saved.", "这里的修改还没有保存。"),
            actions = listOf(
                AlertAction(t("Keep Editing", "继续编辑"), AlertRole.Cancel) { asking = false },
                AlertAction(t("Discard", "放弃"), AlertRole.Destructive) {
                    asking = false
                    leave()
                },
            ),
        )
    }
    return tryLeave
}

/**
 * What leaves every page shown at once (a notification tapped, 工单 #297 #40): [go] at once when nothing is being
 * edited with changes not saved (LocalUnsavedEdits), else once the owner said to discard them; kept editing, not at all.
 */
@Composable
fun rememberLeaveAll(): (go: () -> Unit) -> Unit {
    val unsaved = LocalUnsavedEdits.current
    var leaving by remember { mutableStateOf<(() -> Unit)?>(null) }
    leaving?.let { go ->
        IosAlert(
            onDismissRequest = { leaving = null },
            title = t("Discard changes?", "放弃修改？"),
            message = t(
                "Opening this leaves the page you are editing, and what you changed there hasn't been saved.",
                "打开它会离开正在编辑的页面，那里的修改还没有保存。",
            ),
            actions = listOf(
                AlertAction(t("Keep Editing", "继续编辑"), AlertRole.Cancel) { leaving = null },
                AlertAction(t("Discard and Open", "放弃并打开"), AlertRole.Destructive) {
                    leaving = null
                    go()
                },
            ),
        )
    }
    return remember(unsaved) { { go: () -> Unit -> if (unsaved.isNullOrEmpty()) go() else leaving = go } }
}
