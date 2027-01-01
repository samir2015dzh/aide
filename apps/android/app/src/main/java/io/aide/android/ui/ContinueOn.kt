package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.ListContinueTargetsResponse
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.cancellable
import io.aide.android.model.stageText
import io.aide.android.model.whyNot
import kotlinx.coroutines.launch
import java.time.Instant

// Continue On (工单 #250, docs/continue-on.md) on the session page, as on the desktop: its ⋯ menu's "在…上继续",
// the owner's other machines in a sheet (those that can't take it greyed, with why), the move as it goes over the
// conversation, and where a moved session went on or came from.

/** Whether s can be offered to go on on another machine: another machine, s neither archived nor moved. */
fun continuable(world: World, s: Session): Boolean =
    world.machines.size > 1 && s.status != SessionStatus.ARCHIVED && s.continuedToSessionId.isEmpty()

/** The session page's ⋯ menu, in its bar: 稍后再看; finding words in it; "在…上继续…", where it can, opens the machines. */
@Composable
fun SessionMoreMenu(s: Session, later: (Instant?) -> Unit, onFind: () -> Unit, onContinue: (() -> Unit)?) {
    var open by remember { mutableStateOf(false) }
    Box {
        BarButton(onClick = { open = true }) { Icon(AideIcons.More, t("More actions", "更多操作")) }
        SessionMenu(s, open, { open = false }, later, listOfNotNull(
            MenuEntry(t("Find in this session", "在会话里查找")) { open = false; onFind() },
            if (onContinue != null) MenuEntry(t("Continue on…", "在…上继续…")) { open = false; onContinue() } else null,
        ))
    }
}

/** The owner's other machines for s: one chosen, the move starts and the sheet closes. */
@Composable
fun ContinueSheet(model: AppModel, s: Session, close: () -> Unit) {
    val world by model.world.collectAsState()
    var res by remember(s.sessionId) { mutableStateOf<Result<ListContinueTargetsResponse>?>(null) }
    LaunchedEffect(s.sessionId) { res = model.continueTargets(s) }
    IosSheet(onDismissRequest = close, title = t("Continue on", "在…上继续")) {
        Column(Modifier.fillMaxWidth().heightIn(max = 520.dp).padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val note = @Composable { text: String, error: Boolean ->
                Text(text, style = MaterialTheme.typography.bodyMedium, color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 4.dp))
            }
            val r = res
            when {
                r == null -> note(t("Looking at your machines…", "正在查看你的机器…"), false)
                r.isFailure -> note(r.exceptionOrNull()?.message.orEmpty(), true)
                else -> {
                    val got = r.getOrThrow()
                    val refused = got.refused.takeIf { it.isNotEmpty() }?.let { whyNot(io.aide.android.api.ContinueTarget(machineName = world.machines.firstOrNull { it.machineId == s.machineId }?.machineName ?: s.machineId, reason = it, code = got.refusedCode)) }
                    if (refused != null) note(refused, true)
                    else if (got.busy) note(t("Its turn is still running: it moves once the turn ends.", "这一轮还在进行：会等它结束再迁移。"), false)
                    if (got.targets.isEmpty()) note(t("No other machine yet.", "还没有别的机器。"), false)
                    Column {
                        got.targets.forEachIndexed { i, m ->
                            val why = if (refused != null) null else whyNot(m)
                            val can = m.available && refused == null
                            Column(
                                Modifier.groupRow(i, got.targets.size).then(if (can) Modifier.rowPress { close(); model.continueOn(s, m.machineId, m.machineName) } else Modifier)
                                    .padding(horizontal = 16.dp, vertical = 12.dp),
                            ) {
                                Text(m.machineName, style = MaterialTheme.typography.bodyLarge, color = if (can) MaterialTheme.colorScheme.onSurface else aide.faint)
                                why?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                            }
                        }
                    }
                }
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}

/**
 * Over s's conversation: where it went on (archived here) or came from, and its move as it goes — called off, its
 * turn interrupted to go now (asked first), or failed, to try again.
 */
@Composable
fun ContinueStrip(model: AppModel, s: Session, world: World, open: (String) -> Unit) {
    val moves by model.moves.collectAsState()
    val m = moves[s.sessionId]
    val name = { id: String -> world.machines.firstOrNull { it.machineId == id }?.machineName ?: id }
    var asking by remember { mutableStateOf(false) }
    val strip = Modifier.fillMaxWidth().background(aide.fill).padding(horizontal = 14.dp, vertical = 8.dp)
    val small = MaterialTheme.typography.labelMedium
    val to = when {
        s.continuedToSessionId.isNotEmpty() -> s.continuedToSessionId to name(s.continuedToMachineId)
        m != null && m.stage == "done" && m.newSessionId.isNotEmpty() -> m.newSessionId to m.machineName
        else -> null
    }
    if (to != null) {
        Row(strip, verticalAlignment = Alignment.CenterVertically) {
            Text(t("Continued on ${to.second}: this one is archived, read-only.", "已在 ${to.second} 上继续：这里的会话已归档，只读。"), Modifier.weight(1f), style = small, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(t("Open", "打开"), style = small, color = MaterialTheme.colorScheme.primary, modifier = Modifier.dimPress { open(to.first) }.padding(start = 10.dp, top = 4.dp, bottom = 4.dp))
        }
        return
    }
    if (s.continuedFromSessionId.isNotEmpty()) {
        Text(
            t("Continued from ${name(s.continuedFromMachineId)}: its files and conversation came along.", "从 ${name(s.continuedFromMachineId)} 迁移而来：文件和对话都已带过来。"),
            strip, style = small, color = MaterialTheme.colorScheme.primary, maxLines = 2, overflow = TextOverflow.Ellipsis,
        )
    }
    if (m == null || m.stage == "done") return
    Column(strip, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(m.stageText(), style = small, color = if (m.error != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface)
        m.error?.let { Text(it, style = small, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        if (m.stage == "sending" && m.total > 0 && m.error == null) {
            val share = (m.sent.toFloat() / m.total).coerceIn(0f, 1f)
            Box(Modifier.fillMaxWidth().height(3.dp).clip(RoundedCornerShape(2.dp)).background(aide.separator)) {
                Box(Modifier.fillMaxWidth(share).height(3.dp).background(MaterialTheme.colorScheme.primary))
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (m.stage == "waiting" && m.error == null) TintedButton({ asking = true }) { Text(t("Interrupt and move now", "立即中断并迁移")) }
            if (m.cancellable) TintedButton({ model.cancelMove(s.sessionId) }) { Text(t("Cancel", "取消")) }
            if (m.error != null) {
                TintedButton({ model.continueOn(s, m.machineId, m.machineName) }) { Text(t("Try again", "重试")) }
                TintedButton({ model.dismissMove(s.sessionId) }) { Text(t("Dismiss", "关闭")) }
            }
            Spacer(Modifier.width(0.dp))
        }
    }
    if (asking) IosAlert(
        onDismissRequest = { asking = false },
        title = t("Interrupt the turn and move it to ${m.machineName}?", "中断这一轮并迁移到 ${m.machineName}？"),
        message = t("The turn under way stops where it is; the session then moves with what it did so far.", "正在进行的这一轮会停在当前位置，随后带着已做的部分迁移过去。"),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { asking = false },
            AlertAction(t("Interrupt and move", "中断并迁移"), AlertRole.Destructive) { asking = false; model.scope.launch { model.interrupt(s) } },
        ),
    )
}
