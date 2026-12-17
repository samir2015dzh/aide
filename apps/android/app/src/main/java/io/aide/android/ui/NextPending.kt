package io.aide.android.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import io.aide.android.model.World
import io.aide.android.model.nextPending
import io.aide.android.model.pendingQueue

/**
 * 下一个待处理 (工单 #295 条目 3), in a session page's bar: the next session 需要你处理 lists after this one (model/NextPending.kt,
 * as the desktop's), opened in this page's place, so back goes to the list as before; how many others wait on its
 * corner. Shown only while another waits. Nothing is marked: it only goes there.
 */
@Composable
fun NextPendingButton(world: World, current: String, open: (String) -> Unit) {
    val (next, others) = remember(world, current) {
        val sessions = world.sessions.values.map(world::shown)
        nextPending(sessions, current) to pendingQueue(sessions).count { it.sessionId != current }
    }
    if (next == null) return
    BarButton(onClick = { open(next.sessionId) }) {
        Box {
            Icon(AideIcons.Next, t("Next waiting on you: ${io.aide.android.model.displayTitle(next)}", "下一个待处理：${io.aide.android.model.displayTitle(next)}"))
            Box(Modifier.align(Alignment.TopEnd).offset(x = 10.dp, y = (-8).dp)) { CountBadge(others, Tone.Warn) }
        }
    }
}
