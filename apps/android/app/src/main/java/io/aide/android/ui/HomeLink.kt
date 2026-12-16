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
import androidx.compose.foundation.layout.BoxWithConstraints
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
 * The home page's 链路 card (安卓重新设计稿 v1; laid out again for the owner's 2026-12-16 ask): who is at work now on
 * the left (this phone when nothing runs), Aide in the middle, the machines on the right. A link that is up is an
 * accent line whose dashes flow; one that is down is a faint dotted line, so a solid-looking line never reads as
 * "connected" by mistake. Aide sits halfway between the two ends, so both sides' lines are the same length.
 * [connected]: this phone's own link to the relay, the phone's line.
 */
@Composable
fun HomeLinkCard(machines: List<Machine>, working: List<Session>, modifier: Modifier = Modifier, connected: Boolean = true) {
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
    val quiet = aide.faint.copy(alpha = 0.55f)
    val summary = t("$online of ${machines.size} machines connected", "${machines.size} 台机器，${online} 台在线")
    Column(modifier.fillMaxWidth().aideCard().padding(horizontal = 16.dp, vertical = 12.dp).clearAndSetSemantics { contentDescription = summary }) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(t("Link", "链路"), style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold), color = MaterialTheme.colorScheme.onSurface)
            Spacer(Modifier.weight(1f))
            // A machine that is off is no alarm: said in a quiet word, its own dot grey below; none online is.
            Row(verticalAlignment = Alignment.CenterVertically) {
                PulseDot(if (online == 0) aide.red else aide.green, 7.dp, pulsing = false)
                Spacer(Modifier.width(6.dp))
                Text(
                    summary, fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    color = when (online) { 0 -> aide.redText; machines.size -> aide.greenText; else -> MaterialTheme.colorScheme.onSurfaceVariant },
                )
            }
        }
        Spacer(Modifier.height(10.dp))
        val lefts = agents.size.coerceAtLeast(1)
        val rows = maxOf(lefts, shownMachines.size)
        BoxWithConstraints(Modifier.fillMaxWidth().height(if (rows > 2) 84.dp else 60.dp)) {
            // Where the ends are: the left node's edge, each machine's dot; Aide halfway between them.
            val leftEdge = LEFT_NODE
            val dotX = maxWidth - MACHINE_COL
            val hubX = (leftEdge + dotX) / 2f
            Canvas(Modifier.matchParentSize()) {
                val midY = size.height / 2f
                val hub = Offset(hubX.toPx(), midY)
                val half = HUB.toPx() / 2f + 3.dp.toPx()
                val flowing = PathEffect.dashPathEffect(floatArrayOf(5.dp.toPx(), 5.dp.toPx()), -flow * 10.dp.toPx())
                val dotted = PathEffect.dashPathEffect(floatArrayOf(1.5.dp.toPx(), 4.dp.toPx()))
                fun link(from: Offset, to: Offset, up: Boolean) =
                    drawLine(if (up) live.copy(alpha = 0.75f) else quiet, from, to, (if (up) 1.8.dp else 1.4.dp).toPx(), StrokeCap.Round, if (up) flowing else dotted)
                val leftUp = connected
                for (i in 0 until lefts) {
                    val y = midY + rowOffset(i, lefts, LEFT_STEP).toPx()
                    link(Offset(leftEdge.toPx() + 4.dp.toPx(), y), Offset(hub.x - half, hub.y), leftUp)
                }
                shownMachines.forEachIndexed { i, m ->
                    val y = midY + rowOffset(i, shownMachines.size, RIGHT_STEP).toPx()
                    link(Offset(hub.x + half, hub.y), Offset(dotX.toPx() - 4.dp.toPx(), y), connected && m.online)
                }
            }
            // Left: the faces at work, or this phone when nothing runs (tinted while it is connected).
            if (agents.isEmpty()) Box(Modifier.align(Alignment.CenterStart)) {
                if (connected) IconTile(AideIcons.Phone, aide.accentSubtle, aide.accent, size = LEFT_NODE, iconSize = 18.dp, corner = 10.dp)
                else IconTile(AideIcons.Phone, aide.fill, aide.faint, size = LEFT_NODE, iconSize = 18.dp, corner = 10.dp)
            } else agents.forEachIndexed { i, a ->
                Box(Modifier.align(Alignment.CenterStart).offset(x = (LEFT_NODE - 26.dp) / 2f, y = rowOffset(i, agents.size, LEFT_STEP))) { AgentFace(a, 26) }
            }
            // The hub.
            Box(
                Modifier.align(Alignment.CenterStart).offset(x = hubX - HUB / 2f).size(HUB).clip(RoundedCornerShape(12.dp))
                    .background(Brush.linearGradient(listOf(Color(0xFF2B88D8), Color(0xFF0063B1)))),
                contentAlignment = Alignment.Center,
            ) { Text("A", color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.Bold) }
            // Right: the machines, their dots pulsing while they are online.
            shownMachines.forEachIndexed { i, m ->
                Row(Modifier.align(Alignment.CenterEnd).width(MACHINE_COL).offset(y = rowOffset(i, shownMachines.size, RIGHT_STEP)), verticalAlignment = Alignment.CenterVertically) {
                    PulseDot(if (m.online) aide.green else aide.disabled, 7.dp, pulsing = m.online)
                    Spacer(Modifier.width(7.dp))
                    Text(m.machineName.ifEmpty { m.machineId.take(8) }, style = MaterialTheme.typography.labelLarge, color = if (m.online) MaterialTheme.colorScheme.onSurface else aide.faint, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        if (machines.size > shownMachines.size) Text(t("and ${machines.size - shownMachines.size} more", "还有 ${machines.size - shownMachines.size} 台"), style = MaterialTheme.typography.labelSmall, color = aide.faint, modifier = Modifier.align(Alignment.End))
    }
}

private val LEFT_STEP = 30.dp
private val RIGHT_STEP = 26.dp
private val MACHINE_COL = 104.dp
private val LEFT_NODE = 34.dp
private val HUB = 38.dp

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
