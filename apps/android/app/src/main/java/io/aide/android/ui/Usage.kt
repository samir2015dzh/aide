package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.QueryWorkResponse
import io.aide.android.model.AppModel
import io.aide.android.model.UsageGroup
import io.aide.android.model.UsagePart
import io.aide.android.model.World
import io.aide.android.model.agentTitle
import io.aide.android.model.tokensText
import io.aide.android.model.usageGroups
import io.aide.android.model.usageParts
import io.aide.android.model.usageRequest
import io.aide.android.model.usageTotals
import java.time.LocalDate
import kotlin.math.roundToInt

import androidx.compose.foundation.border
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.rememberCoroutineScope
import io.aide.android.api.SilentBurnAlert
import io.aide.android.model.BurnText
import io.aide.android.model.burnText
import java.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** The grouping's name on its control, as the desktop's (按编码 Agent | 按机器). */
fun usageGroupName(g: UsageGroup): String = when (g) {
    UsageGroup.Agent -> t("By coding agent", "按编码 Agent")
    UsageGroup.Machine -> t("By machine", "按机器")
}

/** A part by its name, never its id (工单 #139): a machine since removed says so. */
fun usagePartName(p: UsagePart, group: UsageGroup, world: World): String = when {
    p.other -> t("Other", "其他")
    group == UsageGroup.Agent -> agentTitle(p.id)
    else -> world.machines.firstOrNull { it.machineId == p.id }?.machineName ?: t("Removed machine", "已移除的机器")
}

/** Background silent quota burn alert cards (#215) with one-click Stop Now. */
@Composable
fun SilentBurnAlerts(
    model: AppModel,
    machineFilter: String? = null,
    openSession: (String) -> Unit = {},
) {
    val world by model.world.collectAsState()
    val scope = rememberCoroutineScope()
    var stopping by remember { mutableStateOf<Set<String>>(emptySet()) }
    // Stopped here (工单 #243: feedback in place): the card stays a moment saying what became of it, though its
    // machine has dropped the alert.
    var stopped by remember { mutableStateOf<Map<String, Triple<String, SilentBurnAlert, String>>>(emptyMap()) }
    LaunchedEffect(stopped) {
        if (stopped.isNotEmpty()) {
            delay(8_000)
            stopped = emptyMap()
        }
    }
    val alerts = remember(world.machines, machineFilter, stopped) {
        world.machines
            .filter { machineFilter == null || it.machineId == machineFilter }
            .flatMap { m -> m.status?.silentBurns.orEmpty().map { m.machineName to it } }
            .filter { (_, a) -> a.sessionId !in stopped }
    }
    if (alerts.isEmpty() && stopped.isEmpty()) return
    val now = Instant.now()
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        alerts.forEach { (machineName, alert) ->
            SilentBurnCard(
                machineName = machineName,
                alert = alert,
                text = burnText(alert, now),
                busy = alert.sessionId in stopping,
                stoppedNote = null,
                onOpen = { if (alert.sessionId.isNotEmpty()) openSession(alert.sessionId) },
                onStop = {
                    val sid = alert.sessionId
                    if (sid.isEmpty() || sid in stopping) return@SilentBurnCard
                    stopping = stopping + sid
                    scope.launch {
                        val ok = model.interruptSessionId(sid)
                        stopping = stopping - sid
                        if (ok) {
                            val note = if (alert.kind == "unattended_session") t("Stopped: the turn interrupted, the alert cleared", "已停止：回合已中断，预警解除")
                                else t("Stopped: its agent process let go, the alert cleared", "已停止：Agent 进程已释放，预警解除")
                            stopped = stopped + (sid to Triple(machineName, alert, note))
                        }
                    }
                },
            )
        }
        stopped.values.forEach { (machineName, alert, note) ->
            SilentBurnCard(machineName, alert, burnText(alert, now), busy = false, stoppedNote = note, onOpen = { openSession(alert.sessionId) }, onStop = {})
        }
    }
}

@Composable
private fun SilentBurnCard(
    machineName: String,
    alert: SilentBurnAlert,
    text: BurnText,
    busy: Boolean,
    stoppedNote: String?,
    onOpen: () -> Unit,
    onStop: () -> Unit,
) {
    val shape = RoundedCornerShape(Radius.Lg)
    val edge = if (stoppedNote != null) aide.green else aide.red
    Row(
        Modifier.fillMaxWidth().aideCard(shape).border(1.dp, edge.copy(alpha = 0.35f), shape).rowPress(onClick = onOpen),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(3.dp).heightIn(min = 64.dp).background(edge))
        Column(Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            val title = alert.title.ifEmpty { alert.sessionId.take(12) }
            Text(
                if (alert.kind == "safety_monitor") t("Safety Monitor · $title", "安全守护升级预警 · $title") else t("Background use · $title", "后台静默消耗预警 · $title"),
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.SemiBold,
                color = if (stoppedNote != null) MaterialTheme.colorScheme.onSurface else aide.redText,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(listOf(if (alert.agent.isNotEmpty()) agentTitle(alert.agent) else "", machineName).filter { it.isNotEmpty() }.joinToString(" · "),
                style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (stoppedNote != null) {
                Text(stoppedNote, style = MaterialTheme.typography.bodySmall, color = aide.greenText)
            } else {
                Text(text.what, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface, maxLines = 3, overflow = TextOverflow.Ellipsis)
                if (text.evidence.isNotEmpty()) Text(text.evidence, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 3, overflow = TextOverflow.Ellipsis)
                val turns = listOf(text.turnUse, text.process).filter { it.isNotEmpty() }.joinToString(" · ")
                if (turns.isNotEmpty()) Text(turns, style = MaterialTheme.typography.labelSmall, color = aide.faint, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
        if (stoppedNote == null) {
            TintedButton(
                onClick = onStop,
                enabled = !busy,
                destructive = true,
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                modifier = Modifier.padding(end = 12.dp),
            ) {
                Text(if (busy) t("Stopping…", "停止中…") else t("Stop Now", "立即停止"))
            }
        }
    }
}

/**
 * The Home tab's usage (工单 #142): the past year's tokens and today's, then the year split by coding agent or by
 * machine, each part's tokens and share; the parts add up to the year's number above them. Asked again each day and
 * as the counts move; by agent to start with, as the desktop's.
 */
@Composable
fun UsageCard(model: AppModel, openSession: (String) -> Unit = {}, showSilentBurns: Boolean = true) {
    val world by model.world.collectAsState()
    val today = LocalDate.now()
    var res by remember { mutableStateOf<QueryWorkResponse?>(null) }
    // Not read yet shows a dash, not a 0; not read at all says so with a retry (工单 #288). A later failure keeps the
    // last figures.
    var failed by remember { mutableStateOf(false) }
    var tries by remember { mutableStateOf(0) }
    LaunchedEffect(today, world.workVersion, world.watched, tries) {
        val got = model.queryWork(usageRequest(today))
        if (got != null) res = got
        failed = got == null && res == null
    }
    var group by rememberSaveable { mutableStateOf(usageGroups.first()) }
    val totals = remember(res, today) { usageTotals(res, today) }
    val parts = remember(res, today, group) { usageParts(res, today, group) }
    Column {
        if (showSilentBurns) {
            SilentBurnAlerts(model, openSession = openSession)
        }
        SectionHeader(t("Usage", "用量"))
        Column(Modifier.fillMaxWidth().aideCard().padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.Bottom) {
                Column(Modifier.weight(1f)) {
                    Text(t("Past year · tokens", "近一年 · tokens"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Text(if (res == null) "—" else tokensText(totals.total), style = IosType.Title1)
                }
                Column(horizontalAlignment = Alignment.End) {
                    Text(t("Today", "今天"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Text(if (res == null) "—" else tokensText(totals.today), style = IosType.Headline)
                }
            }
            if (totals.total > 0) {
                Segmented(usageGroups.map { it to usageGroupName(it) }, group, Modifier.fillMaxWidth()) { group = it }
                parts.forEach { p -> UsagePartRow(p, group, world) }
                if (group == UsageGroup.Machine) {
                    Text(
                        t(
                            "A personal agent follows the account, not a machine: what it asks for is counted on the machine whose coding agent did the work",
                            "个人 Agent 跟着账号走，不属于哪台机器：它派的活算在实际干活的编码 Agent 所在的机器上",
                        ),
                        style = IosType.Caption, color = aide.faint,
                    )
                }
            } else if (failed) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(t("Couldn't read usage", "读取失败"), style = IosType.Footnote, color = aide.redText, modifier = Modifier.weight(1f))
                    PlainButton(onClick = { failed = false; tries++ }) { Text(t("Retry", "重试")) }
                }
            } else if (res != null) {
                Text(t("Once you start, the days light up here one by one.", "开始用之后，这里会一天天点亮。"), style = IosType.Footnote, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

/** One part: its face (an agent's) or a mark, its name, its tokens and its share of the year. */
@Composable
private fun UsagePartRow(p: UsagePart, group: UsageGroup, world: World) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        if (group == UsageGroup.Agent && !p.other) {
            AgentFace(p.id, 20)
        } else {
            Box(Modifier.padding(6.dp).size(8.dp).background(if (p.other) aide.disabled else aide.faint, RoundedCornerShape(2.dp)))
        }
        HSpace(8)
        Text(usagePartName(p, group, world), style = IosType.Subheadline, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
        HSpace(8)
        Text(tokensText(p.tokens), style = IosType.Subheadline, fontWeight = FontWeight.SemiBold)
        HSpace(6)
        Text("${(p.share * 100).roundToInt()}%", style = IosType.Caption, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}
