package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.DragInteraction
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.Item
import io.aide.android.model.SessionFeed
import java.time.Instant

/**
 * The key of the row 「从这里开始是新的」 stands over, or null (model/NewSince.kt says which). A visit is from the page
 * coming in front of the owner to its leaving: one begun at the conversation's end opens at that row instead when more
 * than a screen is new, unless the owner has scrolled already or came for a place of their own (jumping).
 */
@Composable
fun rememberNewSince(model: AppModel, feed: SessionFeed, s: Session?, stored: List<Item>, earlier: SessionFeed.Earlier, front: Boolean, follow: FollowEndState, jumping: Boolean): String? {
    val id = feed.sessionId
    // As it was before this visit, which itself marks all of it read, here and on every device.
    val visit = remember(id, front) { Instant.now() }
    val read = remember(id, front) { model.readUpTo(id) }
    val seenTurns = remember(id, front, s != null) { s?.seen?.turns ?: 0 }
    val part = remember(stored, visit, read, seenTurns) { feed.newPart(stored, read, seenTurns, visit) }
    LaunchedEffect(part, stored, earlier, front) { if (front && part.readBack && earlier == SessionFeed.Earlier.Idle) feed.loadEarlier() }
    LaunchedEffect(stored, front) { if (front && feed.lastSeq > 0) model.readUpTo(id, feed.lastSeq) }

    val list = follow.list
    var moved by remember(visit) { mutableStateOf(jumping || !follow.following) }
    LaunchedEffect(list, visit) { list.interactionSource.interactions.collect { if (it is DragInteraction.Start) moved = true } }
    var there by remember(visit) { mutableStateOf(false) }
    val near = with(LocalDensity.current) { 16.dp.roundToPx() }
    // Again as more of it is read: the first of it may fit the screen, all of it not.
    LaunchedEffect(part, visit) {
        if (!front || moved) return@LaunchedEffect
        val at = stored.indexOfFirst { it.key == part.key }
        if (at < 0) {
            // What came after it was the owner's own, from another device: nothing is new after all.
            if (there) follow.toEnd()
            return@LaunchedEffect
        }
        follow.hold()
        list.scrollToItem(at)
        there = true
        // All of it in view, or the end: as any session opens. Said once more that it stays: the scroll to the end this
        // one took over from may have looked like the owner's, at the end.
        if (list.nearEnd(near)) follow.toEnd() else follow.hold()
    }
    return part.key
}

/** 「从这里开始是新的」, over the first row that is new. */
@Composable
fun NewSinceLine() {
    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp).padding(bottom = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Box(Modifier.weight(1f).height(1.dp).background(aide.separator))
        Text(t("New from here", "从这里开始是新的"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Box(Modifier.weight(1f).height(1.dp).background(aide.separator))
    }
}
