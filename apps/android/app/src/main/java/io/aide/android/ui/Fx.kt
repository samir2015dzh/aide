package io.aide.android.ui

import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animate
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawOutline
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.node.invalidateDraw
import androidx.compose.ui.platform.InspectorInfo
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp

// The redesign's motion and its small pieces (安卓重新设计稿 v1, 所有者 2026-12-11 确认): the mica glow behind the tabs,
// cards rising in once, a pulsing dot for what is running, a light band sweeping a running row, icon tiles, and a
// state said as a dot and a word. Everything that moves by itself stops while a list scrolls (工单 #55) and is off
// altogether with the motion setting (MotionSetting.kt).

/** Whether nothing is to move (MotionSetting): what loops asks it; what ends is timed by the setting's scale already. */
@Composable
fun reducedMotion(): Boolean = LocalReducedMotion.current ?: !MotionSetting.on

/** A test or preview may say whether motion is reduced; null follows the setting. */
val LocalReducedMotion = compositionLocalOf<Boolean?> { null }

/** A list's row: it fades in where it is new, out where it went, and slides to its new place; nothing moves by scrolling. */
fun Modifier.itemMotion(at: LazyItemScope): Modifier = with(at) {
    this@itemMotion.animateItem(tween(Motion.Medium, easing = Motion.EaseOut), Motion.spring(IntOffset.VisibilityThreshold), tween(Motion.Short, easing = Motion.EaseOut))
}

/** What folds open and shut in place under something: it grows out from its top edge, what is below making room. */
@Composable
fun Reveal(visible: Boolean, modifier: Modifier = Modifier, content: @Composable () -> Unit) = AnimatedVisibility(
    visible, modifier,
    enter = expandVertically(Motion.smooth(IntSize.VisibilityThreshold), Alignment.Top) + fadeIn(tween(Motion.Medium, easing = Motion.EaseOut)),
    exit = shrinkVertically(Motion.snappy(IntSize.VisibilityThreshold), Alignment.Top) + fadeOut(tween(Motion.Short, easing = Motion.EaseOut)),
) { Column { content() } }

/** [Reveal] of what there is to say, or null: folding away it still says the last, not nothing. */
@Composable
fun <T : Any> RevealOf(value: T?, modifier: Modifier = Modifier, content: @Composable (T) -> Unit) {
    val last = lastOf(value)
    Reveal(value != null, modifier) { last?.let { content(it) } }
}

/** A small thing that comes and goes where nothing else is moved by it (a pill over a list): it grows a little as it fades in, and leaves the same way. */
@Composable
fun Appear(visible: Boolean, modifier: Modifier = Modifier, content: @Composable () -> Unit) = AnimatedVisibility(
    visible, modifier,
    enter = fadeIn(tween(Motion.Medium, easing = Motion.EaseOut)) + scaleIn(Motion.smooth(), initialScale = 0.8f),
    exit = fadeOut(tween(Motion.Short, easing = Motion.EaseOut)) + scaleOut(Motion.snappy(), targetScale = 0.8f),
) { content() }

/** What comes and goes at a line's end (a button, a tag): as [Appear], the line making room for it. */
@Composable
fun AppearInLine(visible: Boolean, modifier: Modifier = Modifier, content: @Composable () -> Unit) = AnimatedVisibility(
    visible, modifier,
    enter = fadeIn(tween(Motion.Medium, easing = Motion.EaseOut)) + scaleIn(Motion.smooth(), initialScale = 0.7f) + expandHorizontally(Motion.smooth(IntSize.VisibilityThreshold), Alignment.End, clip = false),
    exit = fadeOut(tween(Motion.Short, easing = Motion.EaseOut)) + scaleOut(Motion.snappy(), targetScale = 0.7f) + shrinkHorizontally(Motion.snappy(IntSize.VisibilityThreshold), Alignment.End, clip = false),
) { content() }

/**
 * One thing in another's place (a button for a box, a list for its loading ring): the new fades in as the old fades out,
 * the place easing to its size. key: states that are the same thing, which only changes in place.
 */
@Composable
fun <T> Swap(state: T, modifier: Modifier = Modifier, align: Alignment = Alignment.TopStart, key: (T) -> Any? = { it }, content: @Composable (T) -> Unit) = AnimatedContent(
    state, modifier,
    transitionSpec = {
        fadeIn(tween(Motion.Medium, easing = Motion.EaseOut)) togetherWith fadeOut(tween(Motion.Short, easing = Motion.EaseOut)) using
            SizeTransform(clip = false) { _, _ -> Motion.snappy(IntSize.VisibilityThreshold) }
    },
    contentAlignment = align, contentKey = key, label = "swap",
) { content(it) }

/** Words that change in place: the new over the old, faded; where only their numbers change, they just change. */
@Composable
fun WordFade(text: String, modifier: Modifier = Modifier, content: @Composable (String) -> Unit) =
    Swap(text, modifier, Alignment.CenterStart, { it.filterNot(Char::isDigit) }, content)

/** What changes its height inside a sheet or a card: the rest eases along. Not where a list scrolls. */
fun Modifier.easeSize(): Modifier = animateContentSize(Motion.smooth(IntSize.VisibilityThreshold))

/** The last there was to say while [v] is null: what leaves still says it. */
@Composable
fun <T : Any> lastOf(v: T?): T? {
    val last = remember { mutableStateOf(v) }
    if (v != null) last.value = v
    return last.value
}

/** Something that took time to come (a picture read from its machine): faded in, once; there at once where it was here. */
fun Modifier.comeIn(waited: Boolean): Modifier = if (!waited) this else composed {
    val p = remember { Animatable(0f) }
    LaunchedEffect(Unit) { p.animateTo(1f, tween(Motion.Long, easing = Motion.EaseOut)) }
    graphicsLayer { alpha = p.value }
}

/**
 * A fill that eases to its next colour (a state's dot, a picked row). A node of its own that draws: it composes nothing
 * and holds no animation until the colour changes, so it costs a list's rows nothing (工单 #55), and a row that a list
 * uses again for something else starts in that one's colour.
 */
fun Modifier.easedFill(color: Color, shape: Shape = RectangleShape): Modifier = this then EasedFill(color, shape)

private data class EasedFill(val color: Color, val shape: Shape) : ModifierNodeElement<EasedFillNode>() {
    override fun create() = EasedFillNode(color, shape)
    override fun update(node: EasedFillNode) = node.to(color, shape)
    override fun InspectorInfo.inspectableProperties() { name = "easedFill" }
}

private class EasedFillNode(private var color: Color, private var shape: Shape) : Modifier.Node(), DrawModifierNode {
    private var from = color
    private var at = 1f
    private var easing: Job? = null
    private var reused = false

    fun to(next: Color, shape: Shape) {
        this.shape = shape
        val now = lerp(from, color, at)
        val eases = next != color && !reused && isAttached
        easing?.cancel()
        from = if (eases) now else next
        color = next
        at = if (eases) 0f else 1f
        reused = false
        invalidateDraw()
        if (eases) easing = coroutineScope.launch { animate(0f, 1f, animationSpec = tween(Motion.Medium, easing = Motion.EaseOut)) { v, _ -> at = v; invalidateDraw() } }
    }

    override fun onReset() { reused = true; easing?.cancel(); at = 1f }

    override fun ContentDrawScope.draw() {
        drawOutline(shape.createOutline(size, layoutDirection, this), lerp(from, color, at))
        drawContent()
    }
}

/** The keys of the cards that have already risen in, so a card scrolled back into view does not rise again. */
val LocalRisen = compositionLocalOf<MutableSet<Any>?> { null }

/**
 * A card's entrance: up 10dp and in on the decelerate curve, the [index]th a step after the first.
 * Once per [key] while the page lives; none when motion is reduced.
 */
fun Modifier.riseIn(key: Any, index: Int = 0): Modifier = composed {
    val risen = LocalRisen.current
    val reduced = reducedMotion()
    val first = remember(key) { risen == null || risen.add(key) }
    if (reduced || !first || index > 8) return@composed this
    val p = remember(key) { Animatable(0f) }
    LaunchedEffect(key) {
        p.animateTo(1f, tween(Motion.Rise, delayMillis = Motion.Step * index, easing = Motion.EaseOut))
    }
    this.graphicsLayer {
        alpha = p.value
        translationY = (1f - p.value) * 10.dp.toPx()
    }
}

/**
 * The page's mica: soft blue, violet and teal light pooled at the top of the page, slowly breathing (9s). Drawn behind
 * the tabs, over the page colour.
 */
@Composable
fun MicaBackdrop(modifier: Modifier = Modifier) {
    val dark = isSystemInDarkTheme()
    // Still while the page scrolls, as every looping motion (Motion); the value is read where it is drawn, so its
    // frames redraw the backdrop without recomposing the page (工单 #288).
    val still = reducedMotion() || LocalScrolling.current
    val breathe: State<Float> = if (still) Still else {
        val tr = rememberInfiniteTransition(label = "mica")
        tr.animateFloat(0f, 1f, infiniteRepeatable(tween(Motion.Breath / 2, easing = Motion.EaseOut), RepeatMode.Reverse), label = "micaBreath")
    }
    val a = if (dark) 0.55f else 1f
    Canvas(modifier.fillMaxWidth().height(360.dp)) {
        val w = size.width
        val s = 1f + 0.04f * breathe.value
        fun pool(c: Color, cx: Float, cy: Float, r: Float) = drawCircle(
            Brush.radialGradient(listOf(c, c.copy(alpha = 0f)), Offset(cx, cy), r * s), r * s, Offset(cx, cy),
        )
        pool(Color(0xFF78AAFF).copy(alpha = 0.34f * a), w * 0.18f, size.height * 0.20f, w * 0.62f)
        pool(Color(0xFFAA8CFF).copy(alpha = 0.26f * a), w * 0.88f, size.height * 0.12f, w * 0.55f)
        pool(Color(0xFF5AD2DC).copy(alpha = 0.16f * a), w * 0.62f, size.height * 0.52f, w * 0.45f)
    }
}

// A looping motion held still: its frame never changes, read where it is drawn as a running one is.
private val Still: State<Float> = mutableFloatStateOf(0f)
private val StillSweep: State<Float> = mutableFloatStateOf(0.3f)

/** A dot that pulses outward while what it marks is running (a ring growing and fading, 1.4s). */
@Composable
fun PulseDot(color: Color, size: Dp = 8.dp, modifier: Modifier = Modifier, pulsing: Boolean = true) {
    val still = reducedMotion() || LocalScrolling.current || !pulsing
    val pulse: State<Float> = if (still) Still else {
        val tr = rememberInfiniteTransition(label = "pulse")
        tr.animateFloat(0f, 1f, infiniteRepeatable(tween(Motion.Pulse, easing = LinearEasing)), label = "pulseT")
    }
    Box(
        modifier.size(size).drawBehind {
            val t = pulse.value
            if (t > 0f) drawCircle(color.copy(alpha = 0.45f * (1f - t)), radius = this.size.minDimension / 2f + t * 7.dp.toPx())
        }.easedFill(color, CircleShape),
    )
}

/** A light band sweeping across while something runs, fading in as it starts and out as it ends: drawn over the content, along its bottom [thickness], or its top. */
fun Modifier.sweepBar(color: Color, running: Boolean, thickness: Dp = 2.dp, top: Boolean = false): Modifier = composed {
    val there = animateFloatAsState(if (running) 1f else 0f, tween(Motion.Long, easing = Motion.EaseOut), label = "sweepThere")
    val gone by remember { derivedStateOf { there.value == 0f } }
    if (!running && gone) return@composed this
    val still = reducedMotion() || LocalScrolling.current
    val sweep: State<Float> = if (still) StillSweep else {
        val tr = rememberInfiniteTransition(label = "sweep")
        tr.animateFloat(-0.35f, 1f, infiniteRepeatable(tween(Motion.Sweep, easing = Motion.EaseOut)), label = "sweepT")
    }
    this.drawWithContent {
        drawContent()
        val t = sweep.value
        val color = color.copy(alpha = color.alpha * there.value)
        val h = thickness.toPx()
        val y = if (top) 0f else size.height - h
        drawRect(color.copy(alpha = color.alpha * 0.12f), Offset(0f, y), Size(size.width, h))
        drawRect(
            Brush.horizontalGradient(listOf(color.copy(alpha = 0f), color, color.copy(alpha = 0f)), startX = size.width * t, endX = size.width * (t + 0.35f)),
            Offset(size.width * t, y), Size(size.width * 0.35f, h),
        )
    }
}

/** A line icon on a rounded tinted square: what a tile or row is about, seen before it is read. */
@Composable
fun IconTile(icon: ImageVector, fill: Color, tint: Color, size: Dp = 32.dp, iconSize: Dp = 18.dp, corner: Dp = 10.dp) {
    Box(Modifier.size(size).clip(RoundedCornerShape(corner)).background(fill), contentAlignment = Alignment.Center) {
        Icon(icon, null, Modifier.size(iconSize), tint = tint)
    }
}

/** A state said as a vivid dot and a contrast-safe word, no pill behind it; the dot pulses while it is [live]. */
@Composable
fun StatusLabel(text: String, tone: Tone, modifier: Modifier = Modifier, live: Boolean = tone == Tone.Live, ring: Boolean = false) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        if (ring) Box(Modifier.size(7.dp).border(1.5.dp, toneDotColor(tone), CircleShape))
        else PulseDot(toneDotColor(tone), 7.dp, pulsing = live)
        Text(text, color = toneColor(tone), style = IosType.Caption, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** The owner's own bubble: the accent deepening toward its tail, white text on it at >= 4.5:1 throughout. */
@Composable
fun bubbleBrush(): Brush = Brush.linearGradient(listOf(aide.bubble, Color(0xFF0058A6)))
