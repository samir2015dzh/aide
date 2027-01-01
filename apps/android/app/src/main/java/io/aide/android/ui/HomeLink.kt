package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.MachineBots
import io.aide.android.model.Roster
import io.aide.android.model.isLive
import io.aide.android.model.isPutOff
import io.aide.android.push.LiveNotices

/**
 * The home page's 链路 card (所有者 2026-12-16 picked 方案 B1 over the desktop's map, which is too narrow on a phone):
 * whether this phone is connected, and each machine as a capsule — its dot and name, its coding agents' faces, and what
 * runs there now, counted in the desktop map's colours (blue at work, orange asking you, red failed). One that is off is
 * grey and says so. [connected]: this phone's own link to the relay.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun HomeLinkCard(roster: Roster, sessions: Collection<Session>, modifier: Modifier = Modifier, connected: Boolean = true) {
    val machines = roster.machines
    if (machines.isEmpty()) return
    val online = machines.count { it.machine.online }
    val summary = t("$online of ${machines.size} machines connected", "${machines.size} 台机器，${online} 台在线")
    val live = sessions.filter { it.status != SessionStatus.ARCHIVED }
    // Read as one block, but every machine in it said, with its work (工单 #288 #37): not only the count online.
    val said = buildList {
        add(if (connected) t("Phone connected", "手机已连上") else t("Phone not connected", "手机没连上"))
        add(summary)
        machines.forEach { g -> add(machineSaid(g, live.filter { it.machineId == g.machine.machineId })) }
    }.joinToString(t(". ", "。"))
    Column(modifier.fillMaxWidth().aideCard().padding(16.dp).clearAndSetSemantics { contentDescription = said }) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(t("Link", "链路"), style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold), color = MaterialTheme.colorScheme.onSurface)
            Spacer(Modifier.weight(1f))
            PulseDot(if (connected) aide.green else aide.red, 7.dp, pulsing = false)
            Spacer(Modifier.width(6.dp))
            Text(
                if (connected) t("Phone connected", "手机已连上") else t("Phone not connected", "手机没连上"),
                style = IosType.Caption, maxLines = 1, overflow = TextOverflow.Ellipsis,
                color = if (connected) MaterialTheme.colorScheme.onSurfaceVariant else aide.redText,
            )
        }
        Spacer(Modifier.height(12.dp))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            machines.forEach { g -> MachineCapsule(g, live.filter { it.machineId == g.machine.machineId }) }
        }
    }
}

/** A machine as a capsule: green while it is online, its agents' faces and its work beside its name; grey when off. */
@Composable
private fun MachineCapsule(g: MachineBots, sessions: List<Session>) {
    val m = g.machine
    Row(
        Modifier.clip(CircleShape).background(if (m.online) aide.greenSubtle else aide.fill).padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        PulseDot(if (m.online) aide.green else aide.disabled, 7.dp, pulsing = false)
        Spacer(Modifier.width(6.dp))
        Text(
            m.machineName.ifEmpty { m.machineId.take(8) }, style = IosType.Footnote, fontWeight = FontWeight.SemiBold,
            color = if (m.online) aide.greenText else aide.faint, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        Spacer(Modifier.width(6.dp))
        if (!m.online) {
            Text(t("Off", "离线"), style = IosType.Micro, color = aide.faint)
            return@Row
        }
        g.bots.map { it.agent }.filter { it.isNotEmpty() }.distinct().take(5).forEach { a -> Box(Modifier.padding(end = 2.dp)) { AgentFace(a, 14) } }
        val running = sessions.count { isLive(it) }
        val waiting = sessions.count { it.status == SessionStatus.WAITING_INPUT && !isPutOff(it) }
        val failed = sessions.count { LiveNotices.failed(it) && !isLive(it) && !isPutOff(it) }
        if (running + waiting + failed > 0) {
            Spacer(Modifier.width(4.dp))
            Row(Modifier.clip(CircleShape).background(aide.card).padding(horizontal = 6.dp, vertical = 1.dp), verticalAlignment = Alignment.CenterVertically) {
                listOf(Triple(running, aide.accent, aide.blueOnSubtle), Triple(waiting, aide.orange, aide.orangeText), Triple(failed, aide.red, aide.redText))
                    .filter { it.first > 0 }.forEachIndexed { i, (n, dot, text) ->
                        if (i > 0) Spacer(Modifier.width(5.dp))
                        Box(Modifier.size(5.dp).background(dot, CircleShape))
                        Text(" $n", style = IosType.Micro, fontWeight = FontWeight.SemiBold, color = text)
                    }
            }
        }
    }
}

/** A machine's capsule as a screen reader says it: its name, on or off, and what runs there. */
private fun machineSaid(g: MachineBots, sessions: List<Session>): String {
    val m = g.machine
    val name = m.machineName.ifEmpty { m.machineId.take(8) }
    if (!m.online) return t("$name, off", "$name，离线")
    val running = sessions.count { isLive(it) }
    val waiting = sessions.count { it.status == SessionStatus.WAITING_INPUT && !isPutOff(it) }
    val failed = sessions.count { LiveNotices.failed(it) && !isLive(it) && !isPutOff(it) }
    val work = listOfNotNull(
        running.takeIf { it > 0 }?.let { t("$it running", "$it 个运行中") },
        waiting.takeIf { it > 0 }?.let { t("$it waiting for you", "$it 个等你") },
        failed.takeIf { it > 0 }?.let { t("$it failed", "$it 个出错") },
    )
    return if (work.isEmpty()) t("$name, online", "$name，在线") else t("$name, online, ", "$name，在线，") + work.joinToString(t(", ", "，"))
}

/** The quiet line under a tab's title, said as a chip with a dot: what shows is not current yet, and why. */
@Composable
fun SyncChip(text: String, tone: Tone) {
    Row(
        Modifier.padding(start = 18.dp, top = 2.dp, bottom = 6.dp).clip(CircleShape).background(aide.card.copy(alpha = 0.8f))
            .padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        PulseDot(toneDotColor(tone), 6.dp, pulsing = tone == Tone.Live)
        Spacer(Modifier.width(6.dp))
        Text(text, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}
