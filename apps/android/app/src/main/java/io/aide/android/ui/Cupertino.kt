package io.aide.android.ui

import androidx.compose.ui.geometry.CornerRadius
import android.os.Build
import android.view.WindowManager
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.SheetValue
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties

// Apple's controls, drawn here with Compose (工单 #95): no Material control shows its own look anywhere in the app — the
// switch, buttons, alerts, sheets, menus, fields, segmented control, stepper, navigation and tab bars, the spinner are
// these. Each follows the HIG component of the same name, at iOS's sizes.

/** A hairline: one physical pixel, as iOS's separators. */
@Composable
fun Hairline(modifier: Modifier = Modifier, color: Color = aide.separator) {
    val px = with(LocalDensity.current) { 1f.toDp() }
    Box(modifier.fillMaxWidth().height(px).background(color))
}

private fun chevron(name: String, from: Offset, mid: Offset, to: Offset, width: Float) = ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f).path(
    stroke = SolidColor(Color.Black), strokeLineWidth = width, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round,
) { moveTo(from.x, from.y); lineTo(mid.x, mid.y); lineTo(to.x, to.y) }.build()

/** chevron.backward, chevron.forward and checkmark, as SF Symbols draw them (thin, round-capped). */
val BackChevron: ImageVector = chevron("Back", Offset(15.5f, 3.5f), Offset(7f, 12f), Offset(15.5f, 20.5f), 2.6f)
val ForwardChevron: ImageVector = chevron("Forward", Offset(9f, 5f), Offset(16f, 12f), Offset(9f, 19f), 2.4f)
val CheckMark: ImageVector = chevron("Check", Offset(4.5f, 12.5f), Offset(9.5f, 17.5f), Offset(19.5f, 6.5f), 2.6f)

/** A row's disclosure chevron (tertiary label). */
@Composable
fun Chevron() = Icon(ForwardChevron, null, Modifier.size(15.dp), tint = aide.faint)

// Buttons (HIG Buttons): prominent (filled with the accent), tinted (the accent at a fifth), plain (the accent's words).
// Pressed, each gives a little and is highlighted; disabled, each is greyed.

@Composable
private fun IosButton(
    onClick: () -> Unit, modifier: Modifier, enabled: Boolean, bg: Color, fg: Color, shape: RoundedCornerShape, minHeight: Dp,
    contentPadding: PaddingValues, style: androidx.compose.ui.text.TextStyle, content: @Composable RowScope.() -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by animateFloatAsState(if (pressed) 0.97f else 1f, Motion.snappy(), label = "press")
    Row(
        // Drawn at its own height (36dp for most); taps land within 48dp of it (工单 #288 #18).
        modifier.tapArea(interaction, enabled, onClick = onClick)
            .graphicsLayer { scaleX = scale; scaleY = scale }.heightIn(min = minHeight).clip(shape).background(bg)
            .indication(interaction, Highlight(if (bg == Color.Transparent) Color.Transparent else aide.pressed))
            .graphicsLayer { alpha = if (pressed && bg == Color.Transparent) 0.3f else 1f }
            .padding(contentPadding),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center,
    ) { CompositionLocalProvider(LocalContentColor provides fg, LocalTextStyle provides style) { content() } }
}

/** The prominent button: the accent's ground (or red, for what destroys), 10dp rounded. */
@Composable
fun FilledButton(
    onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, destructive: Boolean = false, large: Boolean = false,
    contentPadding: PaddingValues = PaddingValues(horizontal = 16.dp, vertical = 8.dp), content: @Composable RowScope.() -> Unit,
) = IosButton(
    onClick, modifier, enabled, if (!enabled) aide.fill else if (destructive) aide.red else aide.accent,
    if (!enabled) aide.disabled else if (destructive) Color.White else aide.onAccent, RoundedCornerShape(Radius.Md), if (large) 48.dp else 36.dp, contentPadding,
    (if (large) IosType.Headline else IosType.Subheadline).copy(fontWeight = FontWeight.SemiBold), content,
)

/** Standard Fluent secondary button (or red-text subtle button when destructive, e.g. 中断 per #106). */
@Composable
fun TintedButton(
    onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, destructive: Boolean = false,
    contentPadding: PaddingValues = PaddingValues(horizontal = 14.dp, vertical = 7.dp), content: @Composable RowScope.() -> Unit,
) {
    val bg = when {
        !enabled -> aide.fill
        destructive -> aide.redSubtle
        else -> aide.card
    }
    val fg = when {
        !enabled -> aide.disabled
        destructive -> aide.redText
        else -> MaterialTheme.colorScheme.onSurface
    }
    val shape = RoundedCornerShape(Radius.Md)
    val mod = if (enabled && !destructive) modifier.border(1.dp, aide.controlBorder, shape) else modifier
    IosButton(onClick, mod, enabled, bg, fg, shape, 36.dp, contentPadding, IosType.Subheadline.copy(fontWeight = FontWeight.SemiBold), content)
}

/** The subtle Fluent button: blue text (#005a9e light / #2899f5 dark), dimmed while pressed. */
@Composable
fun PlainButton(
    onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true,
    contentPadding: PaddingValues = PaddingValues(horizontal = 10.dp, vertical = 8.dp), content: @Composable RowScope.() -> Unit,
) = IosButton(onClick, modifier, enabled, Color.Transparent, if (enabled) MaterialTheme.colorScheme.primary else aide.disabled, RoundedCornerShape(Radius.Md), 36.dp, contentPadding, IosType.Subheadline.copy(fontWeight = FontWeight.SemiBold), content)

/** A bar's icon button: 48dp touch target, dimmed while pressed. */
@Composable
fun BarButton(onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, content: @Composable () -> Unit) {
    Box(modifier.size(48.dp).dimPress(enabled, onClick = onClick), contentAlignment = Alignment.Center) {
        CompositionLocalProvider(LocalContentColor provides if (enabled) MaterialTheme.colorScheme.primary else aide.disabled) { content() }
    }
}

/**
 * Fluent navigation bar (工单 #106): 56dp height, acrylic surface over 1px divider,
 * back chevron on the left, title in 16sp SemiBold, actions on the right.
 */
@Composable
fun NavBar(back: (() -> Unit)?, actions: @Composable RowScope.() -> Unit = {}, lead: (@Composable () -> Unit)? = null, title: @Composable () -> Unit) {
    // The redesign's top bar (安卓重新设计稿 v1): a round back icon, then what the page is (a face where there is
    // one) and its title read from the left like the desktop's, then the page's own actions.
    Column(Modifier.fillMaxWidth().background(aide.bar).windowInsetsPadding(WindowInsets.statusBars)) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = 4.dp, end = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (back != null) Box(
                Modifier.size(44.dp).clip(CircleShape).semantics(mergeDescendants = true) { contentDescription = t("Back", "返回") }.dimPress(onClick = back),
                contentAlignment = Alignment.Center,
            ) { Icon(AideIcons.Back, null, Modifier.size(22.dp), tint = MaterialTheme.colorScheme.onSurface) }
            else Spacer(Modifier.width(12.dp))
            if (lead != null) {
                lead()
                Spacer(Modifier.width(10.dp))
            }
            Box(Modifier.weight(1f).padding(vertical = 6.dp), contentAlignment = Alignment.CenterStart) {
                CompositionLocalProvider(LocalTextStyle provides IosType.Headline.copy(textAlign = TextAlign.Start), LocalContentColor provides MaterialTheme.colorScheme.onSurface) { title() }
            }
            Row(verticalAlignment = Alignment.CenterVertically, content = actions)
        }
        Hairline()
    }
}

/** Fluent toggle switch (工单 #106): 40×20dp pill track, 12dp circle thumb, outlined off / the accent's ground on. */
@Composable
fun IosSwitch(checked: Boolean, onCheckedChange: ((Boolean) -> Unit)?, modifier: Modifier = Modifier, enabled: Boolean = true, interaction: MutableInteractionSource = remember { MutableInteractionSource() }) {
    val pressed by interaction.collectIsPressedAsState()
    val pos = animateFloatAsState(if (checked) 1f else 0f, tween(Motion.Short, easing = Motion.EaseOut), label = "switch")
    val stretch = animateDpAsState(if (pressed && enabled) 4.dp else 0.dp, tween(Motion.Short, easing = Motion.EaseOut), label = "knob")
    val accent = aide.accent
    val off = aide.controlStrong
    val knobOn = aide.onAccent
    Box(
        modifier.size(40.dp, 20.dp).graphicsLayer { alpha = if (enabled) 1f else 0.45f }.clip(CircleShape)
            // Track, edge and knob in one drawing, read there: sliding composes nothing.
            .drawBehind {
                val p = pos.value
                val edge = 1.dp.toPx()
                drawRect(lerp(accent.copy(alpha = 0f), accent, p))
                drawRoundRect(lerp(off, accent, p), Offset(edge / 2, edge / 2), Size(size.width - edge, size.height - edge), CornerRadius(size.height / 2), Stroke(edge))
                val knob = 12.dp.toPx() + stretch.value.toPx()
                drawRoundRect(lerp(off, knobOn, p), Offset(4.dp.toPx() + (size.width - 8.dp.toPx() - knob) * p, 4.dp.toPx()), Size(knob, 12.dp.toPx()), CornerRadius(6.dp.toPx()))
            }
            .then(if (onCheckedChange != null) Modifier.toggleable(value = checked, interactionSource = interaction, indication = null, enabled = enabled, role = Role.Switch, onValueChange = { onCheckedChange(it) }) else Modifier),
    )
}

/**
 * A settings row that flips a switch (工单 #288): the whole row is the target, words and all, and a screen reader says
 * the row's words with the switch's state. Pair it with an [IosSwitch] that only shows, passed the same [interaction]
 * so its thumb still stretches while the row is pressed.
 */
@Composable
fun Modifier.switchRow(checked: Boolean, enabled: Boolean = true, interaction: MutableInteractionSource = remember { MutableInteractionSource() }, onChange: (Boolean) -> Unit): Modifier =
    this.toggleable(value = checked, interactionSource = interaction, indication = Highlight(aide.pressed), enabled = enabled, role = Role.Switch, onValueChange = onChange)

/**
 * Puts [text] on the clipboard marked sensitive (工单 #288), so Android 13 and later don't show it in their clipboard
 * preview, nor keyboards in their suggestions. For a secret, a password or a key.
 */
fun copySensitive(context: android.content.Context, label: String, text: String) {
    val clip = android.content.ClipData.newPlainText(label, text)
    clip.description.extras = android.os.PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
    (context.getSystemService(android.content.Context.CLIPBOARD_SERVICE) as? android.content.ClipboardManager)?.setPrimaryClip(clip)
}

/** A Fluent checkbox/radio tick: 20dp rounded square or circle, filled with the accent when checked. */
@Composable
fun RoundCheck(on: Boolean) {
    Box(
        Modifier.size(20.dp).clip(CircleShape).then(if (on) Modifier.background(aide.accent) else Modifier.border(1.5.dp, aide.controlStrong, CircleShape)),
        contentAlignment = Alignment.Center,
    ) { if (on) Icon(CheckMark, null, Modifier.size(13.dp), tint = aide.onAccent) }
}

/** One choice of a list: 48dp touch row, 3dp blue left indicator when picked, checkmark on the right. */
@Composable
fun CheckRow(text: String, checked: Boolean, sub: String? = null, color: Color = Color.Unspecified, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp)
            .then(if (checked) Modifier.background(aide.accentSubtle) else Modifier)
            .selectable(checked, remember { MutableInteractionSource() }, Highlight(aide.pressed), role = Role.RadioButton, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(text, style = IosType.Body, color = color)
            sub?.takeIf { it.isNotEmpty() }?.let { Text(it, style = IosType.Footnote, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
        if (checked) Icon(CheckMark, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.primary)
    }
}

/** Rows as one Fluent grouped card, a hairline between each two from [inset]. */
@Composable
fun <T> GroupRows(items: List<T>, modifier: Modifier = Modifier, inset: Dp = 16.dp, row: @Composable (T) -> Unit) {
    if (items.isEmpty()) return
    Column(modifier.fillMaxWidth().aideCard()) {
        items.forEachIndexed { i, x ->
            if (i > 0) Hairline(Modifier.padding(start = inset))
            row(x)
        }
    }
}

/** Fluent pill segmented control (工单 #106: pill outer track & inner selected pill); disabled: greyed, not to be picked. */
@Composable
fun <T> Segmented(options: List<Pair<T, String>>, selected: T, modifier: Modifier = Modifier, disabled: T? = null, onSelect: (T) -> Unit) {
    val i = options.indexOfFirst { it.first == selected }.coerceAtLeast(0)
    val at by animateFloatAsState(i.toFloat(), tween(Motion.Short, easing = Motion.EaseOut), label = "segment")
    // Taller with a large system font (工单 #288), so its labels aren't cut.
    BoxWithConstraints(modifier.height(fontScaled(36.dp)).clip(CircleShape).background(aide.fill).padding(3.dp)) {
        val w = maxWidth / options.size
        Box(
            Modifier.offset { IntOffset((w * at).roundToPx(), 0) }.width(w).fillMaxHeight()
                .shadow(2.dp, CircleShape, ambientColor = Color.Black.copy(alpha = 0.12f), spotColor = Color.Black.copy(alpha = 0.12f))
                .background(aide.segment, CircleShape),
        )
        Row(Modifier.fillMaxWidth().fillMaxHeight()) {
            options.forEach { (v, label) ->
                val on = v == selected
                Box(
                    Modifier.weight(1f).fillMaxHeight().selectable(on, remember { MutableInteractionSource() }, null, enabled = v != disabled, role = Role.Tab) { onSelect(v) },
                    contentAlignment = Alignment.Center,
                ) { Text(label, style = IosType.Subheadline, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal, color = if (v == disabled) aide.disabled else Color.Unspecified, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            }
        }
    }
}

/** Fluent stepper: − and + on a 10dp rounded bordered track, a divider between. */
@Composable
fun IosStepper(minusEnabled: Boolean, plusEnabled: Boolean, onMinus: () -> Unit, onPlus: () -> Unit) {
    val shape = RoundedCornerShape(Radius.Md)
    Row(Modifier.height(34.dp).clip(shape).background(aide.card).border(1.dp, aide.controlBorder, shape), verticalAlignment = Alignment.CenterVertically) {
        @Composable fun Half(text: String, enabled: Boolean, onClick: () -> Unit) = Box(
            Modifier.width(44.dp).fillMaxHeight().clickable(remember { MutableInteractionSource() }, Highlight(aide.pressed), enabled = enabled, role = Role.Button, onClick = onClick),
            contentAlignment = Alignment.Center,
        ) { Text(text, style = IosType.Glyph, color = if (enabled) MaterialTheme.colorScheme.onSurface else aide.disabled) }
        Half("−", minusEnabled, onMinus)
        Box(Modifier.width(1.dp).height(18.dp).background(aide.separator))
        Half("+", plusEnabled, onPlus)
    }
}

/** Fluent text field (工单 #106): 10dp rounded, 1dp control border + animated bottom accent line (1dp → 2dp Fluent blue on focus), 44dp min height. */
@Composable
fun IosField(
    value: String, onValueChange: (String) -> Unit, modifier: Modifier = Modifier, label: String? = null, placeholder: String? = null,
    enabled: Boolean = true, singleLine: Boolean = true, password: Boolean = false, visualTransformation: VisualTransformation? = null,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default, supportingText: (@Composable () -> Unit)? = null,
    minLines: Int = 1, maxLines: Int = if (singleLine) 1 else Int.MAX_VALUE,
    keyboardActions: KeyboardActions = KeyboardActions.Default,
    // What autofill may put here (a user name, a password), and a control at the field's end (a password's eye).
    autofill: ContentType? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    val fieldShape = RoundedCornerShape(Radius.Md)
    val dark = isSystemInDarkTheme()
    val fieldBg = if (!enabled) aide.fill else if (dark) Color(0x0AFFFFFF) else Color.White
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val accentLineColor by animateColorAsState(
        targetValue = when {
            !enabled -> Color.Transparent
            focused -> aide.accent
            else -> aide.controlAccentLine
        },
        animationSpec = tween(Motion.Short, easing = Motion.EaseOut),
        label = "fieldAccent",
    )
    val accentLineWidth by animateDpAsState(if (focused && enabled) 2.dp else 1.dp, tween(Motion.Short, easing = Motion.EaseOut), label = "fieldLineW")
    Column(modifier, verticalArrangement = Arrangement.spacedBy(5.dp)) {
        label?.let { Text(it, style = IosType.Subheadline.copy(fontWeight = FontWeight.SemiBold), color = MaterialTheme.colorScheme.onSurface, modifier = Modifier.padding(start = 2.dp)) }
        BasicTextField(
            value, onValueChange,
            Modifier.fillMaxWidth().semantics {
                label?.let { contentDescription = it }
                autofill?.let { contentType = it }
            },
            enabled = enabled, singleLine = singleLine,
            minLines = minLines, maxLines = maxLines,
            textStyle = IosType.Subheadline.copy(color = if (enabled) MaterialTheme.colorScheme.onSurface else aide.disabled),
            visualTransformation = visualTransformation ?: if (password) PasswordVisualTransformation() else VisualTransformation.None,
            keyboardOptions = keyboardOptions, keyboardActions = keyboardActions, interactionSource = interaction, cursorBrush = SolidColor(aide.accent),
            decorationBox = { inner ->
                Box(
                    Modifier.fillMaxWidth().heightIn(min = 44.dp).clip(fieldShape).background(fieldBg)
                        .border(1.dp, if (enabled) aide.controlBorder else Color.Transparent, fieldShape)
                        .drawBehind {
                            if (enabled && accentLineColor != Color.Transparent) {
                                val h = accentLineWidth.toPx()
                                drawRect(accentLineColor, topLeft = Offset(0f, size.height - h), size = Size(size.width, h))
                            }
                        }
                        .padding(start = 12.dp, end = if (trailing != null) 0.dp else 12.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.weight(1f).padding(vertical = 11.dp), contentAlignment = Alignment.CenterStart) {
                            if (value.isEmpty() && placeholder != null) Text(placeholder, style = IosType.Subheadline, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = if (singleLine) 1 else 3, overflow = TextOverflow.Ellipsis)
                            inner()
                        }
                        trailing?.invoke()
                    }
                }
            },
        )
        supportingText?.let { CompositionLocalProvider(LocalTextStyle provides IosType.Caption, LocalContentColor provides MaterialTheme.colorScheme.onSurfaceVariant) { Box(Modifier.padding(start = 2.dp)) { it() } } }
    }
}

/** A password's eye at its field's end (工单 #288): shows or hides what was typed; as tall as the field, to tap. */
@Composable
fun RevealButton(shown: Boolean, onToggle: () -> Unit) {
    val desc = if (shown) t("Hide password", "隐藏密码") else t("Show password", "显示密码")
    Box(
        Modifier.size(44.dp).clickable(role = Role.Button, onClickLabel = desc, onClick = onToggle).semantics { contentDescription = desc },
        contentAlignment = Alignment.Center,
    ) {
        Icon(if (shown) AideIcons.EyeOff else AideIcons.Eye, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** Fluent 2 indeterminate ProgressRing: smooth continuous rotation + breathing arc sweep on Canvas without recomposing. */
@Composable
fun ActivityIndicator(modifier: Modifier = Modifier, size: Dp = 20.dp, color: Color = aide.run) {
    val transition = rememberInfiniteTransition(label = "ring")
    val angle by transition.animateFloat(
        initialValue = 0f,
        targetValue = 360f,
        animationSpec = infiniteRepeatable(tween(Motion.Turn, easing = LinearEasing)),
        label = "angle",
    )
    val sweep by transition.animateFloat(
        initialValue = 50f,
        targetValue = 220f,
        animationSpec = infiniteRepeatable(tween(Motion.Flow, easing = FastOutSlowInEasing), RepeatMode.Reverse),
        label = "sweep",
    )
    val track = color.copy(alpha = 0.16f)
    Canvas(modifier.size(size)) {
        val strokeWidth = (this.size.minDimension * 0.11f).coerceIn(2.dp.toPx(), 3.5.dp.toPx())
        val inset = strokeWidth / 2f
        val arcSize = Size(this.size.width - strokeWidth, this.size.height - strokeWidth)
        val topLeft = Offset(inset, inset)
        val stroke = Stroke(width = strokeWidth, cap = StrokeCap.Round)
        drawArc(color = track, startAngle = 0f, sweepAngle = 360f, useCenter = false, topLeft = topLeft, size = arcSize, style = stroke)
        drawArc(color = color, startAngle = angle - 90f, sweepAngle = sweep, useCenter = false, topLeft = topLeft, size = arcSize, style = stroke)
    }
}

/** Floating Fluent snackbar banner (16dp radius). */
@Composable
fun IosSnackbarHost(state: SnackbarHostState, modifier: Modifier = Modifier) {
    SnackbarHost(state, modifier) { d ->
        val shape = RoundedCornerShape(Radius.Lg)
        Box(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp), contentAlignment = Alignment.Center) {
            Row(
                Modifier.shadow(16.dp, shape, ambientColor = Color.Black.copy(alpha = 0.2f), spotColor = Color.Black.copy(alpha = 0.2f))
                    .clip(shape).background(aide.menu).border(1.dp, aide.cardEdge, shape)
                    .padding(start = 16.dp, end = if (d.visuals.actionLabel != null) 4.dp else 16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(d.visuals.message, Modifier.weight(1f, fill = false).padding(vertical = 12.dp), style = IosType.Subheadline, color = MaterialTheme.colorScheme.onSurface)
                // Its action (Undo, 工单 #165), at its end: pressed across the banner's height and a margin each side
                // (工单 #288), drawn where it was.
                d.visuals.actionLabel?.let { a ->
                    Spacer(Modifier.width(4.dp))
                    Text(a, Modifier.dimPress { d.performAction() }.padding(horizontal = 12.dp, vertical = 12.dp), style = IosType.Subheadline, fontWeight = FontWeight.SemiBold, color = aide.onAccentSubtle)
                }
            }
        }
    }
}

/** Fluent bottom sheet (工单 #106): 24dp top corners, 32×4dp pill grabber, elevated Fluent surface. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun IosSheet(onDismissRequest: () -> Unit, title: String? = null, holdOpen: Boolean = false, onHeld: () -> Unit = {}, whole: Boolean = false, content: @Composable ColumnScope.() -> Unit) {
    val k = aide.elevated(isSystemInDarkTheme())
    // Held open (工单 #288: something shown only once, not yet kept): a swipe, the scrim or back asks [onHeld] instead.
    val hold by rememberUpdatedState(holdOpen)
    val held by rememberUpdatedState(onHeld)
    // whole: open to its full height at once, so that the buttons at its foot are seen (工单 #310).
    val state = rememberModalBottomSheetState(skipPartiallyExpanded = whole, confirmValueChange = { v -> if (v == SheetValue.Hidden && hold) { held(); false } else true })
    ModalBottomSheet(
        onDismissRequest = onDismissRequest, sheetState = state, containerColor = k.grouped, contentColor = MaterialTheme.colorScheme.onSurface,
        shape = RoundedCornerShape(topStart = Radius.Xl, topEnd = Radius.Xl), tonalElevation = 0.dp, scrimColor = Color.Black.copy(alpha = 0.45f),
        dragHandle = { Box(Modifier.padding(top = 8.dp, bottom = 6.dp).size(32.dp, 4.dp).clip(CircleShape).background(k.controlAccentLine)) },
    ) {
        CompositionLocalProvider(LocalAideTokens provides k) {
            title?.let { Text(it, style = IosType.Headline, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(bottom = 10.dp)) }
            content()
        }
    }
}

enum class AlertRole { Default, Preferred, Cancel, Destructive }

/** One button of an alert. */
data class AlertAction(val text: String, val role: AlertRole = AlertRole.Default, val enabled: Boolean = true, val onClick: () -> Unit)

/** Behind a dialog's window: dimmed (and blurred on Android 12+). */
@Composable
private fun BlurBehind() {
    val view = LocalView.current
    DisposableEffect(view) {
        (view.parent as? DialogWindowProvider)?.window?.let { w ->
            w.setDimAmount(0.45f)
            if (Build.VERSION.SDK_INT >= 31) {
                w.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
                w.attributes = w.attributes.apply { blurBehindRadius = 40 }
            }
        }
        onDispose {}
    }
}

/**
 * Fluent dialog (工单 #106): 24dp rounded surface, 24dp padding, clear heading & body,
 * Fluent filled/destructive/secondary action buttons.
 */
@Composable
fun IosAlert(onDismissRequest: () -> Unit, title: String, actions: List<AlertAction>, message: String? = null, content: (@Composable ColumnScope.() -> Unit)? = null) {
    val shown = remember { MutableTransitionState(false).apply { targetState = true } }
    // Closed by back, a tap outside or its Cancel, it scales and fades out first, then says so (then); an action that
    // does something runs at once, as it may keep the alert open while it works (a busy Delete).
    var then by remember { mutableStateOf<(() -> Unit)?>(null) }
    val leave = { f: () -> Unit -> if (then == null) { then = f; shown.targetState = false } }
    val gone = shown.isIdle && !shown.currentState
    LaunchedEffect(gone) {
        if (!gone) return@LaunchedEffect
        then?.invoke()
        then = null
        shown.targetState = true // still asked for: it shows again
    }
    Dialog({ leave(onDismissRequest) }, DialogProperties(usePlatformDefaultWidth = false)) {
        BlurBehind()
        val k = aide.elevated(isSystemInDarkTheme())
        val shape = RoundedCornerShape(Radius.Xl)
        CompositionLocalProvider(LocalAideTokens provides k) {
            AnimatedVisibility(
                shown,
                enter = scaleIn(Motion.smooth(), initialScale = 0.94f) + fadeIn(tween(Motion.Short, easing = Motion.EaseOut)),
                exit = scaleOut(Motion.snappy(), targetScale = 0.96f) + fadeOut(tween(Motion.Short, easing = Motion.EaseOut)),
            ) {
                Column(Modifier.widthIn(min = 296.dp, max = 340.dp).clip(shape).background(k.menu).border(1.dp, k.cardEdge, shape).padding(20.dp)) {
                    Column(
                        Modifier.fillMaxWidth().heightIn(max = 460.dp).verticalScroll(rememberScrollState()).padding(bottom = 16.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(title, style = IosType.Title3)
                        message?.let { Text(it, style = IosType.Subheadline, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                        content?.let { c ->
                            Column(Modifier.fillMaxWidth().padding(top = 4.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                CompositionLocalProvider(LocalTextStyle provides IosType.Subheadline) { c() }
                            }
                        }
                    }
                    @Composable fun Btn(a: AlertAction, m: Modifier) {
                        when (a.role) {
                            AlertRole.Preferred -> FilledButton(a.onClick, m, enabled = a.enabled) { Text(a.text) }
                            AlertRole.Destructive -> FilledButton(a.onClick, m, enabled = a.enabled, destructive = true) { Text(a.text) }
                            AlertRole.Cancel -> TintedButton({ leave(a.onClick) }, m, enabled = a.enabled) { Text(a.text) }
                            AlertRole.Default -> TintedButton(a.onClick, m, enabled = a.enabled) { Text(a.text) }
                        }
                    }
                    if (actions.size == 2) {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Btn(actions[0], Modifier.weight(1f))
                            Btn(actions[1], Modifier.weight(1f))
                        }
                    } else Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        actions.forEach { a -> Btn(a, Modifier.fillMaxWidth()) }
                    }
                }
            }
        }
    }
}

/** One item of a menu; sub: what it does, under it. */
data class MenuEntry(val text: String, val enabled: Boolean = true, val checked: Boolean = false, val destructive: Boolean = false, val sub: String = "", val onClick: () -> Unit)

/** Under the anchor, its leading edge on the anchor's (kept on screen), or over it when there is no room under. */
private class UnderAnchor(private val gap: Int, private val margin: Int) : PopupPositionProvider {
    /** The anchor's middle on the menu's near edge: where the menu grows from. */
    var origin by mutableStateOf(TransformOrigin(0.15f, 0f))
        private set

    override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize): IntOffset {
        val x = anchorBounds.left.coerceAtMost(windowSize.width - popupContentSize.width - margin).coerceAtLeast(margin)
        val below = anchorBounds.bottom + gap
        val y = if (below + popupContentSize.height <= windowSize.height - margin) below else (anchorBounds.top - gap - popupContentSize.height).coerceAtLeast(margin)
        if (popupContentSize.width > 0) origin = TransformOrigin(((anchorBounds.center.x - x).toFloat() / popupContentSize.width).coerceIn(0f, 1f), if (y == below) 0f else 1f)
        return IntOffset(x, y)
    }
}

/**
 * Fluent Flyout menu (工单 #106): 16dp rounded panel, 8dp inner padding, 48dp touch rows,
 * 10dp rounded item highlight with 3dp accent left indicator on active/checked item.
 */
@Composable
fun IosMenu(expanded: Boolean, onDismissRequest: () -> Unit, entries: List<MenuEntry>) {
    val state = remember { MutableTransitionState(false) }
    state.targetState = expanded
    if (!state.currentState && !state.targetState) return
    val density = LocalDensity.current
    val position = remember(density) { with(density) { UnderAnchor(6.dp.roundToPx(), 8.dp.roundToPx()) } }
    // Closing, it takes no more touches: what is under it answers at once.
    Popup(popupPositionProvider = position, onDismissRequest = onDismissRequest, properties = PopupProperties(focusable = expanded)) {
        AnimatedVisibility(state, enter = fadeIn(tween(Motion.Short, easing = Motion.EaseOut)), exit = fadeOut(tween(Motion.Short, easing = Motion.EaseOut))) {
            val grown = transition.animateFloat({ Motion.smooth() }, label = "menu") { if (it == EnterExitState.Visible) 1f else 0.9f }
            val shape = RoundedCornerShape(Radius.Lg)
            val rowShape = RoundedCornerShape(Radius.Md)
            val ticks = entries.any { it.checked }
            // A long list (a DSH gateway's models, 工单 #174) scrolls inside the menu, which stays within the screen,
            // its last entry reachable: it was cut off at the window's edge.
            val tallest = (LocalConfiguration.current.screenHeightDp * 0.6f).dp
            Column(
                Modifier.graphicsLayer { scaleX = grown.value; scaleY = grown.value; transformOrigin = position.origin }.padding(12.dp).widthIn(min = 200.dp, max = 290.dp)
                    .shadow(20.dp, shape, ambientColor = Color.Black.copy(alpha = 0.24f), spotColor = Color.Black.copy(alpha = 0.24f))
                    .clip(shape).background(aide.menu).border(1.dp, aide.cardEdge, shape)
                    .heightIn(max = tallest).verticalScroll(rememberScrollState()).padding(6.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                entries.forEach { e ->
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 48.dp).clip(rowShape)
                            .then(if (e.checked) Modifier.background(aide.accentSubtle) else Modifier)
                            .clickable(remember { MutableInteractionSource() }, Highlight(aide.pressed), enabled = e.enabled, role = Role.Button) { e.onClick() }
                            .padding(start = 6.dp, end = 12.dp, top = 10.dp, bottom = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(Modifier.width(3.dp).height(18.dp).clip(CircleShape).background(if (e.checked) aide.accent else Color.Transparent))
                        Spacer(Modifier.width(9.dp))
                        if (ticks) Box(Modifier.width(22.dp)) { if (e.checked) Icon(CheckMark, null, Modifier.size(15.dp), tint = MaterialTheme.colorScheme.primary) }
                        Column {
                            Text(e.text, style = IosType.Subheadline, color = when {
                                !e.enabled -> aide.disabled
                                e.destructive -> aide.redText
                                else -> MaterialTheme.colorScheme.onSurface
                            })
                            if (e.sub.isNotEmpty()) Text(e.sub, style = IosType.Footnote, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
            }
        }
    }
}

/** [base] grown with the system's font size, up to 1.6× (工单 #288): a fixed height that still fits its text. */
@Composable
fun fontScaled(base: Dp): Dp = base * LocalDensity.current.fontScale.coerceIn(1f, 1.6f)
