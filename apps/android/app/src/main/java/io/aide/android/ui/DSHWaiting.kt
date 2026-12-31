package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import io.aide.android.api.ApiError
import io.aide.android.api.DSHQueuedMessage
import io.aide.android.api.DSHSessionQueueResponse
import io.aide.android.api.SessionEvent
import io.aide.android.model.AppModel
import io.aide.android.model.humanError
import io.aide.android.model.userWords
import kotlinx.coroutines.launch

// What a taken-over DSH session has not taken yet, as the desktop's dsh/WaitingRows.tsx has it: DSH's queue of it, and
// before DSH shows it anywhere, the message just sent.

/** A message just sent from here: after, the last event shown then; inQueue: DSH's queue has had it. */
data class DSHJustSent(val requestId: String, val text: String, val files: Int, val steered: Boolean, val after: Long = 0, val inQueue: Boolean = false)

/** Whether the transcript has the message: by its id, or from a machine that does not give one, by its words since. */
private fun written(events: List<SessionEvent>, requestId: String, just: DSHJustSent? = null): Boolean = events.any { e ->
    val m = e.userMessage ?: return@any false
    if (m.clientMessageIds.isNotEmpty()) requestId in m.clientMessageIds
    else just != null && e.seq > just.after && m.from == "owner" && m.text.trim() == just.text.trim()
}

/** The queue without what the transcript already has: DSH writes a message as it takes it up. */
fun dshWaiting(events: List<SessionEvent>, queue: List<DSHQueuedMessage>): List<DSHQueuedMessage> =
    queue.filter { it.requestId.isEmpty() || !written(events, it.requestId) }

/** The message just sent, while nothing else shows it: not the transcript, and not the queue, which it left if it was there. */
fun dshJustSent(events: List<SessionEvent>, queue: List<DSHQueuedMessage>, just: DSHJustSent?): DSHJustSent? = when {
    just == null || written(events, just.requestId, just) -> null
    queue.any { it.requestId == just.requestId } -> just.copy(inQueue = true)
    just.inQueue -> null
    else -> just
}

@Composable
private fun WaitingBubble(text: String, files: Int, ground: Color, says: (@Composable () -> Unit)? = null) {
    val shape = RoundedCornerShape(topStart = Radius.Bubble, topEnd = Radius.Bubble, bottomStart = Radius.Bubble, bottomEnd = Radius.BubbleTail)
    Column(Modifier.widthIn(max = 310.dp).background(ground, shape).padding(horizontal = 14.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        val words = userWords(text, files)
        if (words.isNotBlank()) Text(words, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurface)
        if (files > 0) Text(t("$files attachment(s)", "$files 个附件"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        says?.invoke()
    }
}

private fun steeredIn() = t("Steered in · DSH sees it at its next step", "已插话 · DSH 走到下一步就会看到")

/** The message just sent, until DSH shows it: how it went, over it, as over a message of Aide's own sessions. */
@Composable
fun DSHJustSentRow(m: DSHJustSent) = Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp), horizontalAlignment = Alignment.End) {
    Row(Modifier.padding(end = 6.dp, bottom = 2.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        Icon(if (m.steered) AideIcons.Bolt else AideIcons.Clock, null, Modifier.size(13.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(if (m.steered) steeredIn() else t("Handed to DSH", "已交给 DSH"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    WaitingBubble(m.text, m.files, ground = aide.accentSubtle)
}

/**
 * One message the session has not taken yet: into the turn that runs, or waiting for one of its own; to change, send now
 * or take back. After a turn was stopped it stays, and goes when the owner says so. changed: the queue as it is now, or
 * null, to be asked again.
 */
@Composable
fun DSHWaitingRow(model: AppModel, machineId: String, sessionId: String, q: DSHQueuedMessage, running: Boolean, changed: (DSHSessionQueueResponse?) -> Unit) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var editing by remember { mutableStateOf<String?>(null) }
    fun act(action: String, text: String = "") {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try {
                val now = model.api?.updateDSHQueue(machineId, sessionId, q.itemId, action, text)
                editing = null
                busy = false
                changed(now)
            } catch (e: ApiError) {
                error = humanError(e)
                busy = false
                // The words being changed stay in their box: the row goes with the queue only once it is closed.
                if (editing == null) changed(null)
            }
        }
    }
    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (q.from != "owner") {
            val by = q.fromName.ifEmpty { q.from }
            Text(if (by.isEmpty()) t("Typed in DSH", "在 DSH 里输入") else t("$by via Aide", "$by 经 Aide 发送"), Modifier.padding(end = 6.dp), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        WaitingBubble(q.text, q.attachments.size, aide.orangeSubtle) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Icon(if (q.steering && running) AideIcons.Bolt else AideIcons.Clock, null, Modifier.size(13.dp), tint = aide.orangeText)
                Text(
                    when {
                        running && q.steering -> steeredIn()
                        running -> t("Queued · goes with the next turn", "排队中 · 下一轮发出")
                        else -> t("Waiting: no turn runs · Send Now to go on", "等待中：现在没有在运行的一轮 · 点「直接发送」继续")
                    },
                    style = MaterialTheme.typography.labelSmall, color = aide.orangeText,
                )
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            if (q.editable) TintedButton(onClick = { error = null; editing = q.text }, enabled = !busy) { Text(t("Edit", "修改")) }
            if (!(q.steering && running)) TintedButton(onClick = { act("DSH_QUEUE_ACTION_SEND_NOW") }, enabled = !busy) { Text(t("Send Now", "直接发送")) }
            TintedButton(onClick = { act("DSH_QUEUE_ACTION_REMOVE") }, enabled = !busy, destructive = true) { Text(t("Delete", "删除")) }
        }
        if (editing == null) error?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error) }
    }
    val words = editing ?: return
    IosAlert(
        onDismissRequest = { editing = null; if (error != null) changed(null) },
        title = t("Change the queued message", "修改排队的消息"),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { editing = null; if (error != null) changed(null) },
            AlertAction(t("Save", "保存"), AlertRole.Preferred) { if (words.isNotBlank()) act("DSH_QUEUE_ACTION_EDIT", words) },
        ),
    ) {
        IosField(words, { editing = it }, label = t("Message", "消息"), enabled = !busy, singleLine = false, minLines = 2, maxLines = 8)
        error?.let { Text(it, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.error) }
    }
}
