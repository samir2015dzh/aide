package io.aide.android.ui

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.aide.android.api.Machine
import io.aide.android.api.Session

/**
 * The home page's 链路 card (安卓重新设计稿 v1): who is at work now on the left, Aide in the middle, the machines on
 * the right, joined by lines whose dashes flow while the link is up. A machine out of reach is drawn grey with its line
 * still. Seen at a glance: is everything connected, and who is working.
 */
@Composable
fun HomeLinkCard(machines: List<Machine>, working: List<Session>, modifier: Modifier = Modifier) {
    if (machines.isEmpty()) return
    val agents = working.map { it.agent }.distinct().take(3)
    val shownMachines = machines.take(3)
    val online = machines.count { it.online }
    val still = reducedMotion() || LocalScrolling.current
    val flow = if (still) 0f else {
        val tr = rememberInfiniteTransition(label = "link")
        val v by tr.animateFloat(0f, 1f, infiniteRepeatable(tween(1200, easing = LinearEasing)), label = "linkFlow")
        v
    }
    val live = aide.accent
    val quiet = aide.controlBorder
    val summary = t("$online of ${machines.size} machines connected", "${machines.size} 台机器，${online} 台在线")
    Column(modifier.fillMaxWidth().aideCard().padding(horizontal = 14.dp, vertical = 12.dp).clearAndSetSemantics { contentDescription = summary }) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(t("Link", "链路"), style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold), color = MaterialTheme.colorScheme.onSurface)
            Spacer(Modifier.weight(1f))
            StatusLabel(summary, if (online == machines.size) Tone.Good else if (online == 0) Tone.Bad else Tone.Warn, live = false)
        }
        Spacer(Modifier.height(6.dp))
        val lefts = agents.size.coerceAtLeast(1)
        val rows = maxOf(lefts, shownMachines.size)
        Box(Modifier.fillMaxWidth().height(if (rows > 2) 92.dp else 68.dp)) {
            // The lines first, under the nodes: each left node to the hub, the hub to each machine's dot.
            Canvas(Modifier.matchParentSize()) {
                val hub = Offset(size.width / 2f, size.height / 2f)
                val leftX = 34.dp.toPx()
                val rightX = size.width - MACHINE_COL.toPx() - 4.dp.toPx()
                val dash = PathEffect.dashPathEffect(floatArrayOf(5.dp.toPx(), 5.dp.toPx()), -flow * 10.dp.toPx())
                val w = 1.6.dp.toPx()
                for (i in 0 until lefts) {
                    val y = hub.y + rowOffset(i, lefts, LEFT_STEP).toPx()
                    drawLine(if (agents.isEmpty()) quiet else live.copy(alpha = 0.7f), Offset(leftX, y), Offset(hub.x - 24.dp.toPx(), hub.y), w, StrokeCap.Round, if (agents.isEmpty()) null else dash)
                }
                shownMachines.forEachIndexed { i, m ->
                    val y = hub.y + rowOffset(i, shownMachines.size, RIGHT_STEP).toPx()
                    drawLine(if (m.online) live.copy(alpha = 0.7f) else quiet, Offset(hub.x + 24.dp.toPx(), hub.y), Offset(rightX, y), w, StrokeCap.Round, if (m.online) dash else null)
                }
            }
            // Left: the faces at work, or this phone when nothing runs.
            if (agents.isEmpty()) Box(Modifier.align(Alignment.CenterStart).offset(x = 2.dp)) {
                IconTile(AideIcons.Phone, aide.fill, MaterialTheme.colorScheme.onSurfaceVariant, size = 28.dp, iconSize = 16.dp, corner = 8.dp)
            } else agents.forEachIndexed { i, a ->
                Box(Modifier.align(Alignment.CenterStart).offset(x = 2.dp, y = rowOffset(i, agents.size, LEFT_STEP))) { AgentFace(a, 26) }
            }
            // The hub.
            Box(
                Modifier.align(Alignment.Center).size(44.dp).clip(RoundedCornerShape(14.dp))
                    .background(Brush.linearGradient(listOf(Color(0xFF2B88D8), Color(0xFF0063B1)))),
                contentAlignment = Alignment.Center,
            ) { Text("A", color = Color.White, fontSize = 20.sp, fontWeight = FontWeight.Bold) }
            // Right: the machines, their dots pulsing while they are online.
            shownMachines.forEachIndexed { i, m ->
                Row(Modifier.align(Alignment.CenterEnd).width(MACHINE_COL).offset(y = rowOffset(i, shownMachines.size, RIGHT_STEP)), verticalAlignment = Alignment.CenterVertically) {
                    PulseDot(if (m.online) aide.green else aide.disabled, 7.dp, pulsing = m.online)
                    Spacer(Modifier.width(6.dp))
                    Text(m.machineName.ifEmpty { m.machineId.take(8) }, style = MaterialTheme.typography.labelMedium, color = if (m.online) MaterialTheme.colorScheme.onSurface else aide.faint, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        if (machines.size > shownMachines.size) Text(t("and ${machines.size - shownMachines.size} more", "还有 ${machines.size - shownMachines.size} 台"), style = MaterialTheme.typography.labelSmall, color = aide.faint, modifier = Modifier.align(Alignment.End))
    }
}

private val LEFT_STEP = 30.dp
private val RIGHT_STEP = 24.dp
private val MACHINE_COL = 100.dp

/** Where the [i]th of [n] nodes sits from the middle, a [step] apart. */
private fun rowOffset(i: Int, n: Int, step: androidx.compose.ui.unit.Dp) = step * (i - (n - 1) / 2f)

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
