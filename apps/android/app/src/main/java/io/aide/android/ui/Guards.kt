package io.aide.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue

/**
 * Back, while something is being edited (工单 #288): it leaves the editing, not the page, and when there are changes it
 * asks first, so a slip of the back gesture never throws away what was typed. [leave] is what back does once allowed
 * (close the editor, or pop the page). What it returns does the same for a page's own back button.
 */
@Composable
fun DiscardGuard(enabled: Boolean, dirty: Boolean, leave: () -> Unit): () -> Unit {
    var asking by remember { mutableStateOf(false) }
    val tryLeave = { if (dirty) asking = true else leave() }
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
