package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.displayTitle
import io.aide.android.model.isPutOff
import io.aide.android.model.laterBack
import io.aide.android.model.laterChoice
import io.aide.android.model.laterChoices
import io.aide.android.model.laterNow
import io.aide.android.model.laterTitle
import java.time.Instant

// 稍后再看 (model/Later.kt) in a session's menus and on Home, as the desktop's.

/**
 * A session's menu, with 「稍后再看」 in it where later is given: its tap turns the menu into the times to put it off to.
 * Put off already, 「现在就看」 is there instead and takes it back. later: until when, or null for that.
 */
@Composable
internal fun SessionMenu(s: Session?, open: Boolean, close: () -> Unit, later: ((Instant?) -> Unit)?, entries: List<MenuEntry>) {
    var picking by remember { mutableStateOf(false) }
    // Opened again, it is the menu: not as it closes, its entries still to be seen.
    LaunchedEffect(open) { if (open) picking = false }
    val entry = when {
        s == null || later == null || s.status == SessionStatus.ARCHIVED -> null
        isPutOff(s) -> MenuEntry(laterNow()) { close(); later(null) }
        else -> MenuEntry(laterTitle() + "…") { picking = true }
    }
    IosMenu(open, close, if (picking && later != null) remember { laterChoices(Instant.now()) }.map { (c, at) -> MenuEntry(laterChoice(c)) { close(); later(at) } } else listOfNotNull(entry) + entries)
}

/** How many list items [putOffSection] puts in for n sessions: its heading, and its rows while it is open. */
internal fun putOffItems(n: Int, open: Boolean): Int = if (n == 0) 0 else 1 + if (open) n else 0

/** 「稍后再看」 on Home: the sessions put off, folded, each with when it comes back, the first one first, and 「现在就看」. */
internal fun LazyListScope.putOffSection(sessions: List<Session>, world: World, model: AppModel, opened: Boolean, toggle: () -> Unit, open: (String) -> Unit) {
    if (sessions.isEmpty()) return
    item(key = "h-later", contentType = "fold") { FoldHeading(laterTitle(), sessions.size, opened, Modifier.itemMotion(this), onToggle = toggle) }
    if (opened) itemsIndexed(sessions, key = { _, s -> "later-${s.sessionId}" }, contentType = { _, _ -> "later" }) { i, s ->
        Box(Modifier.itemMotion(this).groupRow(i, sessions.size, inset = 56.dp)) {
            RowWithMenu(s, { model.archiveFromList(s) }, { model.togglePinned(s) }, { open(s.sessionId) }, later = { model.setLater(s, it) }) { press ->
                Row(Modifier.fillMaxWidth().then(press).padding(horizontal = 16.dp, vertical = 11.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Box(Modifier.size(28.dp).background(aide.fill, CircleShape), contentAlignment = Alignment.Center) {
                        Icon(AideIcons.Clock, null, Modifier.size(15.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(displayTitle(s), style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text("${laterBack(s)} · ${world.senderName(s)}", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    TintedButton(onClick = { model.setLater(s, null) }) { Text(laterNow(), maxLines = 1) }
                }
            }
        }
    }
}
