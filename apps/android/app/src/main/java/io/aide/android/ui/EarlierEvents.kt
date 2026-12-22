package io.aide.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.aide.android.model.Item
import io.aide.android.model.SessionFeed

/** How many rows can come in above for a list to find the row it stood on by its key by itself (it looks 100 past its window). */
private const val FOUND_BY_KEY = 90

/**
 * Keeps the row being read where it is as earlier ones come in above (工单 #308). A lazy list does so by the row's key,
 * which it looks for near where the row was only: past that, it is told where the row went.
 */
@Composable
fun KeepPlaceAsEarlierCome(list: LazyListState, items: List<Item>) {
    val was = remember(list) { arrayOfNulls<String>(1) }
    SideEffect {
        val first = was[0]
        val now = items.firstOrNull()?.key
        if (first != null && now != first) {
            val came = items.indexOfFirst { it.key == first }
            if (came > FOUND_BY_KEY) list.requestScrollToItem(list.firstVisibleItemIndex + came, list.firstVisibleItemScrollOffset)
        }
        was[0] = now
    }
}

/**
 * Over the top of a conversation while the part before it is read, once the owner is near it (near), or could not be:
 * then a tap reads it again (工单 #308). Over the list, not in it: the row being read keeps its place.
 */
@Composable
fun EarlierPill(state: SessionFeed.Earlier, near: Boolean, list: LazyListState, modifier: Modifier = Modifier, retry: () -> Unit) {
    val atTop by remember(list) { derivedStateOf { list.firstVisibleItemIndex < 4 } }
    AnimatedVisibility(
        visible = near && atTop && state != SessionFeed.Earlier.Idle,
        modifier = modifier,
        enter = fadeIn(tween(Motion.Short)),
        exit = fadeOut(tween(Motion.Short)),
    ) {
        val failed = state == SessionFeed.Earlier.Failed
        val look = Modifier
            .shadow(8.dp, CircleShape, ambientColor = Color.Black.copy(alpha = 0.16f), spotColor = Color.Black.copy(alpha = 0.16f))
            .clip(CircleShape)
            .background(aide.menu)
            .border(1.dp, aide.cardEdge, CircleShape)
        Row(
            (if (failed) Modifier.pressableArea(look, onClick = retry) else look)
                .semantics { liveRegion = LiveRegionMode.Polite }
                .padding(horizontal = 13.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (failed) Icon(AideIcons.Warning, null, Modifier.size(14.dp), tint = Warning) else ActivityIndicator(size = 14.dp)
            Text(
                if (failed) t("Couldn’t load earlier messages", "没读到更早的对话") else t("Loading earlier messages…", "正在读取更早的对话…"),
                style = IosType.Caption,
                color = MaterialTheme.colorScheme.onSurface,
            )
            if (failed) Text(t("Retry", "重试"), style = IosType.Caption, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.primary)
        }
    }
}
