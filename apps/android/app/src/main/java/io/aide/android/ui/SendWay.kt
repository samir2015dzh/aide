package io.aide.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.unit.IntSize
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.aide.android.api.MessageRoute
import io.aide.android.api.QueuedMessage
import io.aide.android.api.Session
import io.aide.android.model.SendWay
import io.aide.android.model.SendWays
import io.aide.android.model.sendWays
import io.aide.android.model.userWords


// Where a message sent while a turn runs goes (工单 #302), as the desktop's session/SendWay.tsx says and shows it.

class SendWayChoice(val ways: SendWays, val way: SendWay, val choose: (SendWay) -> Unit) {
    val label get() = if (way == SendWay.STEER) t("Steer", "插话发送") else t("Queue", "排队发送")
}

/**
 * The way the next message into s goes; null when there is nothing to choose. Steered where the agent takes it, as
 * before there was a choice; the owner's own choice holds for the turn it was made in.
 */
@Composable
fun rememberSendWay(s: Session?): SendWayChoice? {
    var chosen by rememberSaveable(s?.sessionId, s?.progress?.turnCount) { mutableStateOf<SendWay?>(null) }
    val ways = s?.let(::sendWays) ?: return null
    return SendWayChoice(ways, if (ways != SendWays.STEER) SendWay.QUEUE else chosen ?: SendWay.STEER) { chosen = it }
}

/**
 * The send button: an arrow and, while a turn runs (way), how this message goes, in a word that opens both ways with
 * what each means; an agent that takes nothing mid-turn has the first greyed, saying why. It is one button that widens
 * for the word and closes again round the arrow.
 */
@Composable
internal fun SendButton(agent: String, way: SendWayChoice?, can: Boolean, sending: Boolean, send: () -> Unit) {
    val fg = if (can) Color.White else if (way != null) MaterialTheme.colorScheme.onSurfaceVariant else aide.disabled
    // Read as it is drawn: fading from grey to blue composes nothing.
    val fill = animateColorAsState(if (can) aide.accent else aide.fill, tween(Motion.Medium, easing = Motion.EaseOut), label = "sendFill")
    Row(Modifier.height(32.dp).drawBehind { drawRoundRect(fill.value, cornerRadius = CornerRadius(size.height / 2f)) }, verticalAlignment = Alignment.CenterVertically) {
        // Closing, it still says the last way.
        val last = remember { mutableStateOf(way) }
        if (way != null) last.value = way
        AnimatedVisibility(
            way != null,
            enter = fadeIn(tween(Motion.Medium, easing = Motion.EaseOut)) + expandHorizontally(Motion.smooth(IntSize.VisibilityThreshold), Alignment.End),
            exit = fadeOut(tween(Motion.Short, easing = Motion.EaseOut)) + shrinkHorizontally(Motion.snappy(IntSize.VisibilityThreshold), Alignment.End),
        ) { last.value?.let { WayWord(agent, it, fg) } }
        Box(Modifier.pressableArea(Modifier.size(32.dp).clip(CircleShape), can, send), contentAlignment = Alignment.Center) {
            Swap(sending, align = Alignment.Center) {
                if (it) ActivityIndicator(size = 17.dp, color = fg) else Icon(AideIcons.Send, way?.label ?: t("Send", "发送"), Modifier.size(20.dp), tint = fg)
            }
        }
    }
}

/** The word of a [SendButton], and the line between it and the arrow. */
@Composable
private fun WayWord(agent: String, c: SendWayChoice, fg: Color) {
    var open by remember { mutableStateOf(false) }
    val word = if (c.way == SendWay.STEER) t("Steer", "插话") else t("Queue", "排队")
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box {
            val label = t("How this message goes: $word", "这条消息怎么送：$word")
            Row(
                Modifier.fillMaxHeight().clip(RoundedCornerShape(topStart = 16.dp, bottomStart = 16.dp)).semantics(mergeDescendants = true) { contentDescription = label }.pressable { open = true }.padding(start = 12.dp, end = 6.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                WordFade(word, Modifier.clearAndSetSemantics {}) { Text(it, style = IosType.Subheadline, fontWeight = FontWeight.SemiBold, color = fg, maxLines = 1, softWrap = false) }
                Icon(AideIcons.ChevronDown, null, Modifier.size(14.dp), tint = fg)
            }
            val steers = c.ways == SendWays.STEER
            fun pick(w: SendWay) { open = false; c.choose(w) }
            IosMenu(open, { open = false }, listOf(
                MenuEntry(t("Steer", "插话"), enabled = steers, checked = c.way == SendWay.STEER, sub = when (c.ways) {
                    SendWays.AGENT_CANNOT -> t("$agent can't take a message mid-turn: this one waits for the next turn", "$agent 不能在一轮中途收消息，这条会排到下一轮")
                    SendWays.OTHERS_TURN -> t("Another agent asked for this turn: your message waits for the next one", "这一轮是别的 Agent 发起的，这条会排到下一轮")
                    else -> t("Goes into the running turn: $agent sees it at its next step", "插进正在跑的这一轮，$agent 走到下一步就会看到")
                }) { pick(SendWay.STEER) },
                MenuEntry(t("Queue", "排队"), checked = c.way == SendWay.QUEUE, sub = t("Waits for this turn to end, then goes as the next one", "等这一轮跑完，作为下一轮发出")) { pick(SendWay.QUEUE) },
            ))
        }
        Box(Modifier.width(1.dp).height(20.dp).background(fg.copy(alpha = 0.35f)))
    }
}

/** Over a message sent while a turn ran: whether it went into that turn, or waited for its own. */
@Composable
fun WayLabel(route: String) {
    val text = when (route) {
        MessageRoute.STEERED -> t("Steered in", "插话")
        MessageRoute.QUEUED -> t("Sent after waiting in the queue", "排队后发出")
        MessageRoute.STEER_FAILED -> t("Couldn't join the previous turn, sent with this one", "没能插进上一轮，改在这一轮发出")
        else -> return
    }
    val color = if (route == MessageRoute.STEER_FAILED) aide.orangeText else MaterialTheme.colorScheme.onSurfaceVariant
    Row(Modifier.padding(end = 6.dp, bottom = 2.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        Icon(if (route == MessageRoute.STEERED) AideIcons.Bolt else AideIcons.Clock, null, Modifier.size(13.dp), tint = color)
        Text(text, style = MaterialTheme.typography.labelSmall, color = color)
    }
}

/** A message waiting on the machine for the next turn; by: who wrote it, when that is not who the conversation belongs to. */
@Composable
fun QueuedMessageRow(q: QueuedMessage, by: String?) {
    val shape = RoundedCornerShape(topStart = Radius.Bubble, topEnd = Radius.Bubble, bottomStart = Radius.Bubble, bottomEnd = Radius.BubbleTail)
    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp), horizontalAlignment = Alignment.End) {
        by?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(end = 6.dp, bottom = 2.dp)) }
        Column(Modifier.widthIn(max = 310.dp).background(aide.orangeSubtle, shape).padding(horizontal = 14.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            val words = userWords(q.text, q.attachments.size)
            if (words.isNotBlank()) Text(words, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurface)
            if (q.attachments.isNotEmpty()) Text(t("${q.attachments.size} attachment(s)", "${q.attachments.size} 个附件"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Icon(AideIcons.Clock, null, Modifier.size(13.dp), tint = aide.orangeText)
                Text(
                    if (q.route == MessageRoute.STEER_FAILED) t("Couldn't join this turn, queued instead · goes with the next turn", "没能插进这一轮，已改为排队 · 下一轮发出")
                    else t("Queued · goes with the next turn", "排队中 · 下一轮发出"),
                    style = MaterialTheme.typography.labelSmall, color = aide.orangeText,
                )
            }
        }
    }
}
