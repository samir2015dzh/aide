package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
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
 * Over the message box while a turn runs: into that turn (插话) or the next one (排队), and what that means, in a
 * sentence. An agent that takes nothing mid-turn has the first greyed, and the sentence says why. Stopping the turn is
 * the red button over it, not a way to send.
 */
@Composable
fun SendWayChooser(agent: String, c: SendWayChoice) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        val label = t("How this message goes", "这条消息怎么送")
        Segmented(
            listOf(SendWay.STEER to t("Steer", "插话"), SendWay.QUEUE to t("Queue", "排队")), c.way,
            Modifier.width(fontScaled(136.dp)).semantics { contentDescription = label },
            disabled = SendWay.STEER.takeIf { c.ways != SendWays.STEER }, onSelect = c.choose,
        )
        Text(
            when {
                c.ways == SendWays.AGENT_CANNOT -> t("$agent can't take a message mid-turn: this one waits for the next turn", "$agent 不能在一轮中途收消息，这条会排到下一轮")
                c.ways == SendWays.OTHERS_TURN -> t("Another agent asked for this turn: your message waits for the next one", "这一轮是别的 Agent 发起的，这条会排到下一轮")
                c.way == SendWay.STEER -> t("Goes into the running turn: $agent sees it at its next step", "插进正在跑的这一轮，$agent 走到下一步就会看到")
                else -> t("Waits for this turn to end, then goes as the next one", "等这一轮跑完，作为下一轮发出")
            },
            Modifier.weight(1f), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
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
