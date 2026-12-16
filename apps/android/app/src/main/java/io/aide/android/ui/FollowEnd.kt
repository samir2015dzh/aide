package io.aide.android.ui

import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.aide.android.model.Item
import kotlinx.coroutines.launch

/** The key the reply being written goes by (Transcript's Item.Draft) until a stored message takes its place. */
const val DRAFT_KEY = "draft"

/**
 * Whether a conversation follows its end, and how many messages came in below while the owner read above (工单 #241),
 * without Compose: the page tells it how the list was scrolled and which messages it holds, in order.
 *
 * Following, new messages and a reply growing as it streams keep the end in view. The owner's own scroll away from
 * the end stops that: nothing pulls the view down any more, and each message that comes in after that counts as
 * unread, until the end is in view again (by the button or by scrolling down). A message counts once: the reply
 * being written (transient, the draft) is the same message as the stored one that ends it, and messages read in
 * above (an earlier page) are not new.
 *
 * following: false for a page that opens elsewhere than at its end (a search hit, a room's head); what it holds
 * when its messages first come is read then.
 */
class EndFollow(following: Boolean = true) {
    var following: Boolean = following
        private set
    var unread: Int = 0
        private set
    private var keys: List<String> = emptyList()
    // The messages there when the owner left the end; null while following (or before the first, not following).
    private var seen: MutableSet<String>? = null

    /**
     * The list moved, or its content did. byOwner: the owner's own finger moves it now (not the page's own scroll);
     * atEnd: its end is in view. Only the owner leaves the end; it is back however the end comes into view.
     */
    fun scrolled(byOwner: Boolean, atEnd: Boolean) {
        if (atEnd) {
            if (!following) toEnd()
        } else if (byOwner && following) {
            hold()
        }
    }

    /** Stays where it is (the owner left the end, or the page took them to a message above): what is there is read. */
    fun hold() {
        following = false
        seen = keys.toMutableSet()
        unread = 0
    }

    /** Back to the end (the button, or the end in view): nothing unread; following again. */
    fun toEnd() {
        following = true
        seen = null
        unread = 0
    }

    /** The conversation's messages now, in order, by key (messageKeys): the ones after what was seen are unread. */
    fun content(messages: List<String>) {
        keys = messages
        if (following) return
        val read = seen ?: if (messages.isEmpty()) return else messages.toMutableSet().also { seen = it }
        var last = messages.indexOfLast { it in read }
        // The reply being written when the owner left, stored since: the stored one is that reply, not a new one.
        if (DRAFT_KEY in read && DRAFT_KEY !in messages) {
            read -= DRAFT_KEY
            messages.getOrNull(last + 1)?.let { read += it; last += 1 }
        }
        unread = messages.size - 1 - last
    }
}

/** Which of a session's items are messages, by key, for the unread count: the owner's, an agent's (streaming too), a session's. */
fun messageKeys(items: List<Item>): List<String> =
    items.mapNotNull { if (it is Item.User || it is Item.Agent || it is Item.Draft || it is Item.Message) it.key else null }

/** An unread count as the button shows it: 99 at most, then "99+". */
fun unreadBadge(n: Int): String = if (n > 99) "99+" else n.toString()

/** The button's words: while the agent writes, said too. */
fun toEndLabel(streaming: Boolean): String = if (streaming) t("Streaming · Latest", "正在输出 · 回到底部") else t("Jump to latest", "回到底部")

/** The unread messages beside it, or "" with none. */
fun unreadLabel(n: Int): String = if (n <= 0) "" else t("${unreadBadge(n)} new", "${unreadBadge(n)} 条新消息")

/** What a screen reader says of the button: its words and the unread count. */
fun toEndDescription(streaming: Boolean, unread: Int): String =
    if (unread <= 0) toEndLabel(streaming) else toEndLabel(streaming) + t(", ${unreadBadge(unread)} new message${if (unread == 1) "" else "s"}", "，${unreadBadge(unread)} 条新消息")

/** Whether the list's end is in view: nothing more below, or less than tolerancePx of it. */
internal fun LazyListState.nearEnd(tolerancePx: Int): Boolean {
    if (!canScrollForward) return true
    val info = layoutInfo
    val last = info.visibleItemsInfo.lastOrNull() ?: return true
    if (last.index < info.totalItemsCount - 1) return false
    return last.offset + last.size + info.afterContentPadding - info.viewportEndOffset <= tolerancePx
}

/**
 * To the very end of the list: the end of its last item, not its top. smooth: eased all the way (the button), else
 * at once from far (a page opening) and eased from near. Small steps (a streaming reply's next line) go at once.
 */
internal suspend fun LazyListState.scrollToEnd(smooth: Boolean, smallPx: Float) {
    repeat(8) {
        if (!canScrollForward) return
        val info = layoutInfo
        val total = info.totalItemsCount
        val last = info.visibleItemsInfo.lastOrNull() ?: return
        if (last.index < total - 1) {
            // animateScrollToItem goes most of a long way at once itself.
            if (smooth || last.index >= total - 3) animateScrollToItem(total - 1) else scrollToItem(total - 1)
        } else {
            val rest = (last.offset + last.size + info.afterContentPadding - info.viewportEndOffset).toFloat()
            if (rest <= 0f) return
            if (rest > smallPx) animateScrollBy(rest) else scrollBy(rest)
        }
    }
}

/** A conversation list's following of its end and unread count (工单 #241); rememberFollowEnd makes and runs it. */
@Stable
class FollowEndState internal constructor(val list: LazyListState, following: Boolean) {
    private val logic = EndFollow(following)

    /** The view keeps to the end; when not, the button shows. */
    var following by mutableStateOf(following)
        private set

    /** Messages come in since the owner left the end. */
    var unread by mutableIntStateOf(0)
        private set

    // The page's own scroll is running: not the owner's finger.
    internal var auto by mutableStateOf(false)
    // The next scroll to the end eases all the way (the button).
    internal var smooth = false

    private fun sync() {
        following = logic.following
        unread = logic.unread
    }

    /** Stay here: the page itself takes the owner to a message above (a search hit), or reads in earlier ones. */
    fun hold() { logic.hold(); sync() }

    /** To the end and following it; smooth: eased all the way, as the button goes. */
    fun toEnd(smooth: Boolean = false) {
        this.smooth = smooth
        logic.toEnd()
        sync()
    }

    internal fun scrolled(byOwner: Boolean, atEnd: Boolean) { logic.scrolled(byOwner, atEnd); sync() }

    internal fun content(keys: List<String>) { logic.content(keys); sync() }
}

/**
 * Follows the list's end while the owner is there, and only then (工单 #241): a new message, or the last one growing
 * as it streams, keeps the end in view; once the owner scrolls up, nothing pulls the view down, and messages that come
 * in are counted. keys: the conversation's messages in order (messageKeys); startAtEnd: false for a page that opens
 * elsewhere (it then follows from when its end comes into view). Show ToBottomPill with it.
 */
@Composable
fun rememberFollowEnd(list: LazyListState, keys: List<String>, startAtEnd: Boolean = true): FollowEndState {
    val state = remember(list) { FollowEndState(list, startAtEnd) }
    val density = LocalDensity.current
    val tolerancePx = with(density) { 16.dp.roundToPx() }
    val smallPx = with(density) { 48.dp.toPx() }
    LaunchedEffect(state, keys) { state.content(keys) }
    // Who moved the list, and whether its end is in view.
    LaunchedEffect(state, tolerancePx) {
        snapshotFlow { Triple(list.isScrollInProgress && !state.auto, list.layoutInfo.totalItemsCount > 0, list.nearEnd(tolerancePx)) }
            .collect { (byOwner, any, end) -> if (any) state.scrolled(byOwner, end) }
    }
    // Following and short of the very end, the owner's finger off it: to the end. Each layout counts (the last
    // message growing as it streams), not the number of items alone.
    LaunchedEffect(state, smallPx) {
        snapshotFlow { if (state.following && !list.isScrollInProgress && list.canScrollForward) list.layoutInfo else null }
            .collect { layout ->
                if (layout == null) return@collect
                val smooth = state.smooth
                state.smooth = false
                state.auto = true
                // Its own job: the owner's finger cancels the scroll, not this effect.
                launch {
                    try { list.scrollToEnd(smooth, smallPx) } finally { state.auto = false }
                }.join()
            }
    }
    return state
}

/**
 * The "back to the end" button over the foot of a conversation (工单 #241): shown once the owner has scrolled up,
 * with the messages come in since; a tap eases to the very end. Put it in the box the list fills, aligned to its
 * bottom: above the page's bottom bar (the composer), never over it.
 */
@Composable
fun ToBottomPill(follow: FollowEndState, modifier: Modifier = Modifier, streaming: Boolean = false) {
    androidx.compose.animation.AnimatedVisibility(
        visible = !follow.following,
        modifier = modifier,
        enter = fadeIn(tween(Motion.Short)),
        exit = fadeOut(tween(Motion.Short)),
    ) {
        val n = follow.unread
        val description = toEndDescription(streaming, n)
        val tap = { follow.toEnd(smooth = true) }
        Row(
            // Drawn about 30dp tall; taps land within 48dp of it (工单 #288 #18).
            Modifier
                .pressableArea(
                    Modifier
                        .shadow(8.dp, CircleShape, ambientColor = Color.Black.copy(alpha = 0.16f), spotColor = Color.Black.copy(alpha = 0.16f))
                        .clip(CircleShape)
                        .background(aide.menu)
                        .border(1.dp, aide.cardEdge, CircleShape),
                    onClick = tap,
                )
                .clearAndSetSemantics {
                    contentDescription = description
                    role = Role.Button
                    onClick { tap(); true }
                }
                .padding(horizontal = 13.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (streaming) Box(Modifier.size(7.dp).background(aide.accent, CircleShape))
            Text(
                toEndLabel(streaming),
                style = IosType.Caption,
                fontWeight = FontWeight.SemiBold,
                color = if (streaming) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
            )
            if (n > 0) {
                Box(Modifier.clip(CircleShape).background(aide.accent).padding(horizontal = 7.dp, vertical = 1.dp), contentAlignment = Alignment.Center) {
                    Text(unreadLabel(n), style = IosType.Caption, fontWeight = FontWeight.SemiBold, color = Color.White, maxLines = 1)
                }
            }
            Icon(
                AideIcons.ChevronDown,
                null,
                Modifier.size(16.dp),
                tint = if (streaming) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}
