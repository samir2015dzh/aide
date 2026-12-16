package io.aide.android.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * The one "show more / show less" link (工单 #288 #39): its words and a chevron that turns as it opens, in place of
 * the ▾ ▸ glyphs written beside words, each in its own size; read as expanded or collapsed.
 */
@Composable
fun ExpandLink(
    text: String,
    open: Boolean,
    modifier: Modifier = Modifier,
    style: TextStyle = MaterialTheme.typography.labelLarge,
    onToggle: () -> Unit,
) {
    val reduced = reducedMotion()
    val turn by animateFloatAsState(if (open) 90f else 0f, if (reduced) snap() else tween(Motion.Short, easing = Motion.EaseOut), label = "expand")
    val tint = MaterialTheme.colorScheme.primary
    Row(
        // The padding a caller gives goes inside the press, so the whole padded line answers a tap.
        Modifier.dimPressArea(onClick = onToggle).semantics { stateDescription = if (open) t("Expanded", "已展开") else t("Collapsed", "已收起") }.then(modifier),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(text, style = style, color = tint)
        Spacer(Modifier.width(2.dp))
        Icon(AideIcons.ChevronRight, null, Modifier.size(14.dp).rotate(turn), tint = tint)
    }
}

/** A step's mark in a checklist, drawn rather than typed: done a check, under way a half-filled ring, not begun a ring. */
@Composable
fun StepMark(done: Boolean, going: Boolean, tint: Color, size: Dp = 12.dp) {
    if (done) {
        Icon(AideIcons.Check, null, Modifier.size(size + 2.dp), tint = tint)
        return
    }
    Canvas(Modifier.size(size)) {
        val line = 1.5.dp.toPx()
        val r = (this.size.minDimension - line) / 2
        val c = Offset(this.size.width / 2, this.size.height / 2)
        drawCircle(tint, r, c, style = Stroke(line))
        if (going) drawArc(tint, -90f, 180f, useCenter = true, topLeft = Offset(c.x - r, c.y - r), size = androidx.compose.ui.geometry.Size(r * 2, r * 2))
    }
}
