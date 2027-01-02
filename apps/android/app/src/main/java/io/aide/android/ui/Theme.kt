package io.aide.android.ui

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.SpringSpec
import androidx.compose.animation.core.spring
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalRippleConfiguration
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

// Design tokens for Android, the desktop's look (#325, styles/fluent-tokens.css): neutral greys, hairlines rather
// than shadows, graphite for what can be pressed. Colour is for state only: blue (run) works, orange waits for the
// owner, green is in order, red failed; each has a darker or lighter shade for words.

/** Status text colours with >= 4.5:1 contrast on page and card surfaces (工单 #106). */
val Positive: Color @Composable @ReadOnlyComposable get() = LocalAideTokens.current.greenText
val Warning: Color @Composable @ReadOnlyComposable get() = LocalAideTokens.current.orangeText

/**
 * Surfaces, lines, fills and state colours. A state's vivid fill (green / orange / red / run) goes with a text colour
 * (greenText / orangeText / redText / runText) of at least 4.5:1 on the page, a card and the state's own tint.
 */
@Immutable
data class AideTokens(
    /** What can be pressed or is chosen: graphite (near white in the dark). */
    val accent: Color,
    val accentPressed: Color,
    /** Words and marks on [accent]. */
    val onAccent: Color,
    /** The owner's own message: a quiet grey, in the page's ink. */
    val bubble: Color,
    val onBubble: Color,
    /** What runs: its dot, its moving band, its words and its tint. */
    val run: Color,
    val runText: Color,
    val runSubtle: Color,
    /** Row divider. */
    val separator: Color,
    /** Control border (#d1d1d1 light / #484644 dark), input bottom accent line, and toggle/check outline. */
    val controlBorder: Color,
    val controlAccentLine: Color,
    val controlStrong: Color,
    /** Neutral subtle fills for quiet pills, secondary chips, and disabled buttons. */
    val fill: Color,
    val fill2: Color,
    /** Card surface. */
    val card: Color,
    /** Card & floating panel hairline stroke. */
    val cardEdge: Color,
    /** Sunken block inside a card (code blocks, tool details, nested workbenches). */
    val inset: Color,
    /** Secondary metadata text colour. */
    val faint: Color,
    /** Disabled text & offline/idle dots. */
    val disabled: Color,
    /** Page background. */
    val grouped: Color,
    /** Pressed row/control overlay. */
    val pressed: Color,
    /** Acrylic bar surface (app bar, bottom navigation bar). */
    val bar: Color,
    /** Dialog / flyout surface. */
    val menu: Color,
    /** Switch off track fill. */
    val switchOff: Color,
    /** Segmented control active pill. */
    val segment: Color,
    /** Links and words that can be pressed. */
    val accentText: Color,
    /** Words on [accentSubtle]. */
    val onAccentSubtle: Color,
    val accentSubtle: Color,
    /** Vivid status fills (dots, filled danger/caution badges). */
    val green: Color,
    val red: Color,
    val orange: Color,
    /** Contrast-checked status text colours (>= 4.5:1 on page, card, and subtle pill). */
    val greenText: Color,
    val redText: Color,
    val orangeText: Color,
    /** Subtle pill backgrounds. */
    val greenSubtle: Color,
    val orangeSubtle: Color,
    val redSubtle: Color,
    /** Words on an [orange] count. */
    val onCaution: Color,
    /** Unselected tab icon & label colour. */
    val gray: Color,
)

private val DarkTokens = AideTokens(
    accent = Color(0xFFD8D9DE), accentPressed = Color.White, onAccent = Color(0xFF17181B),
    bubble = Color(0xFF2D2D33), onBubble = Color(0xFFEDEDF1),
    run = Color(0xFF6AA9EE), runText = Color(0xFF7FB6F2), runSubtle = Color(0x246AA9EE),
    separator = Color(0xFF2B2B31),
    controlBorder = Color(0xFF3A3A42), controlAccentLine = Color(0xFF82828C), controlStrong = Color(0xFFB9B9C2),
    fill = Color(0x14FFFFFF), fill2 = Color(0x1AFFFFFF),
    card = Color(0xFF1F1F23), cardEdge = Color(0x14FFFFFF), inset = Color(0xFF18181B),
    faint = Color(0xFFA6A6B0), disabled = Color(0xFF74747E),
    grouped = Color(0xFF161619), pressed = Color(0x0FFFFFFF),
    bar = Color(0xF01F1F23), menu = Color(0xFF28282D),
    switchOff = Color.Transparent, segment = Color(0xFF34343A),
    accentText = Color(0xFFC6C8CE), onAccentSubtle = Color(0xFFEDEDF1), accentSubtle = Color(0x17FFFFFF),
    green = Color(0xFF55B985), red = Color(0xFFD13F3F), orange = Color(0xFFE69A50),
    greenText = Color(0xFF7BCCA1), redText = Color(0xFFF28B82), orangeText = Color(0xFFEEAB68),
    greenSubtle = Color(0x2155B985), orangeSubtle = Color(0x24E69A50), redSubtle = Color(0x24E5645F),
    onCaution = Color(0xFF17181B), gray = Color(0xFF9B9BA4),
)

private val LightTokens = AideTokens(
    accent = Color(0xFF3A3B41), accentPressed = Color(0xFF17181B), onAccent = Color.White,
    bubble = Color(0xFFE7E7EB), onBubble = Color(0xFF1C1C21),
    run = Color(0xFF2F7FD6), runText = Color(0xFF1F69BD), runSubtle = Color(0x1A2F7FD6),
    separator = Color(0xFFE8E8EC),
    controlBorder = Color(0xFFD6D6DC), controlAccentLine = Color(0xFF8E8E98), controlStrong = Color(0xFF55555E),
    fill = Color(0x0D1C1C21), fill2 = Color(0x121C1C21),
    card = Color.White, cardEdge = Color(0x171C1C21), inset = Color(0xFFF7F7F9),
    faint = Color(0xFF5C5C65), disabled = Color(0xFF9B9BA4),
    grouped = Color(0xFFF4F4F6), pressed = Color(0x0D1C1C21),
    bar = Color(0xF0FFFFFF), menu = Color.White,
    switchOff = Color.Transparent, segment = Color.White,
    accentText = Color(0xFF45474E), onAccentSubtle = Color(0xFF1C1C21), accentSubtle = Color(0x0F1C1C21),
    green = Color(0xFF3AA76D), red = Color(0xFFD13F3F), orange = Color(0xFFE0872F),
    greenText = Color(0xFF22774A), redText = Color(0xFFB93636), orangeText = Color(0xFF9C4F0B),
    greenSubtle = Color(0x1F3AA76D), orangeSubtle = Color(0x1FE0872F), redSubtle = Color(0x17D64545),
    onCaution = Color(0xFF17181B), gray = Color(0xFF64646D),
)

/** Elevated surface tokens for sheets and dialogs (one step above the page). */
fun AideTokens.elevated(dark: Boolean): AideTokens = if (!dark) {
    copy(grouped = Color(0xFFF4F4F6), card = Color.White, inset = Color(0xFFF7F7F9))
} else {
    copy(grouped = Color(0xFF1F1F23), card = Color(0xFF28282D), inset = Color(0xFF18181B))
}

val LocalAideTokens = staticCompositionLocalOf { LightTokens }

/** The app's surfaces and lines (AideTokens) where the theme is. */
val aide: AideTokens
    @Composable @ReadOnlyComposable get() = LocalAideTokens.current

/**
 * Fluent motion tokens (工单 #106): decelerate curve cubic-bezier(0.1, 0.9, 0.2, 1),
 * durations 150ms (fast) / 200ms (mid) / 250ms (slow, cap).
 */
object Motion {
    val EaseOut = CubicBezierEasing(0.1f, 0.9f, 0.2f, 1f)
    const val Short = 150
    const val Medium = 200
    const val Long = 250
    const val Damping = 0.95f
    const val Stiffness = 460f
    fun <T> spring(visibilityThreshold: T? = null): SpringSpec<T> = spring(Damping, Stiffness, visibilityThreshold)
    fun <T> snappy(visibilityThreshold: T? = null): SpringSpec<T> = spring(1f, 700f, visibilityThreshold)
    fun <T> smooth(visibilityThreshold: T? = null): SpringSpec<T> = spring(1f, Stiffness, visibilityThreshold)
    /** The tab bar's alone: its pill and icon overshoot a little as they land. */
    fun <T> lively(visibilityThreshold: T? = null): SpringSpec<T> = spring(0.6f, Stiffness, visibilityThreshold)

    /** A page's cards coming in, once: how long each takes, and how long after the one before it begins. */
    const val Rise = 500
    const val Step = 60

    // What loops, while something runs: one round of each.
    const val Turn = 1100
    const val Sweep = 1600
    const val Pulse = 1400
    const val Flow = 900
}

/**
 * Rounded Fluent radii (工单 #106, 2026-11-23 owner decision):
 * Sm 6dp (checkbox/inline code), Inner 8dp (nested send button), Md 10dp (controls),
 * Lg 16dp (cards/flyouts), Bubble 18dp (tail 6dp), Xl 24dp (sheets/dialogs).
 */
object Radius {
    val Sm = 6.dp
    val Inner = 8.dp
    val Md = 10.dp
    /** A 48dp tile or a field-sized control (工单 #288 #39: was written as 12dp in place). */
    val Tile = 12.dp
    val Lg = 16.dp
    val Bubble = 18.dp
    val BubbleTail = 6.dp
    val Xl = 24.dp
    /** The floating tab bar and the large face tile. */
    val Bar = 22.dp
}

private fun scheme(dark: Boolean, k: AideTokens) = if (dark) {
    darkColorScheme(
        primary = k.accentText, onPrimary = k.onAccent,
        primaryContainer = k.accentSubtle, onPrimaryContainer = k.onAccentSubtle,
        secondary = Color(0xFFA6A6B0), onSecondary = Color(0xFF161619),
        secondaryContainer = Color(0xFF28282D), onSecondaryContainer = Color(0xFFEDEDF1),
        tertiary = k.orangeText, onTertiary = k.onCaution,
        tertiaryContainer = k.orangeSubtle, onTertiaryContainer = k.orangeText,
        background = k.grouped, onBackground = Color(0xFFEDEDF1),
        surface = k.grouped, onSurface = Color(0xFFEDEDF1),
        surfaceVariant = k.card, onSurfaceVariant = Color(0xFFA6A6B0),
        surfaceDim = k.grouped, surfaceBright = Color(0xFF34343A),
        surfaceContainerLowest = k.grouped, surfaceContainerLow = k.card,
        surfaceContainer = k.card, surfaceContainerHigh = k.menu, surfaceContainerHighest = Color(0xFF3A3A42),
        surfaceTint = Color.Transparent,
        inverseSurface = Color(0xFFEDEDF1), inverseOnSurface = Color(0xFF1C1C21), inversePrimary = Color(0xFF45474E),
        outline = k.controlBorder, outlineVariant = k.separator,
        error = k.redText, onError = Color.White,
        errorContainer = k.redSubtle, onErrorContainer = k.redText,
        scrim = Color.Black,
    )
} else {
    lightColorScheme(
        primary = k.accentText, onPrimary = k.onAccent,
        primaryContainer = k.accentSubtle, onPrimaryContainer = k.onAccentSubtle,
        secondary = Color(0xFF5C5C65), onSecondary = Color.White,
        secondaryContainer = Color(0xFFE8E8EC), onSecondaryContainer = Color(0xFF1C1C21),
        tertiary = k.orangeText, onTertiary = Color.White,
        tertiaryContainer = k.orangeSubtle, onTertiaryContainer = k.orangeText,
        background = k.grouped, onBackground = Color(0xFF1C1C21),
        surface = k.grouped, onSurface = Color(0xFF1C1C21),
        surfaceVariant = k.card, onSurfaceVariant = Color(0xFF5C5C65),
        surfaceDim = k.grouped, surfaceBright = Color.White,
        surfaceContainerLowest = Color.White, surfaceContainerLow = k.card,
        surfaceContainer = k.card, surfaceContainerHigh = k.inset, surfaceContainerHighest = Color(0xFFE8E8EC),
        surfaceTint = Color.Transparent,
        inverseSurface = Color(0xFF1C1C21), inverseOnSurface = Color(0xFFEDEDF1), inversePrimary = Color(0xFFC6C8CE),
        outline = k.controlBorder, outlineVariant = k.separator,
        error = k.redText, onError = Color.White,
        errorContainer = k.redSubtle, onErrorContainer = k.redText,
        scrim = Color.Black,
    )
}

/**
 * Fluent type ramp on Android (工单 #106, system Roboto + Noto Sans CJK):
 * Heading 28/36 SemiBold, Subheading 20/28 SemiBold, Body Large (and report reading) 16/24,
 * Body 14/20, Label/Caption 12/16.
 */
object IosType {
    val LargeTitle = TextStyle(fontSize = 30.sp, lineHeight = 38.sp, fontWeight = FontWeight.Bold, letterSpacing = (-0.3).sp)
    val Title1 = TextStyle(fontSize = 28.sp, lineHeight = 36.sp, fontWeight = FontWeight.SemiBold)
    val Title2 = TextStyle(fontSize = 20.sp, lineHeight = 28.sp, fontWeight = FontWeight.SemiBold)
    val Title3 = TextStyle(fontSize = 20.sp, lineHeight = 28.sp, fontWeight = FontWeight.SemiBold)
    val Headline = TextStyle(fontSize = 16.sp, lineHeight = 24.sp, fontWeight = FontWeight.SemiBold)
    val Body = TextStyle(fontSize = 16.sp, lineHeight = 24.sp)
    val Callout = TextStyle(fontSize = 16.sp, lineHeight = 24.sp)
    val Subheadline = TextStyle(fontSize = 14.sp, lineHeight = 20.sp)
    val Footnote = TextStyle(fontSize = 13.sp, lineHeight = 18.sp)
    val Caption = TextStyle(fontSize = 12.sp, lineHeight = 16.sp)
    val Caption2 = TextStyle(fontSize = 12.sp, lineHeight = 16.sp)
    // The small sizes the pages wrote out by hand (工单 #288 #39): a value under a meter, a tab's label, a count.
    val Label = TextStyle(fontSize = 15.sp, lineHeight = 20.sp)
    val Micro = TextStyle(fontSize = 11.sp, lineHeight = 14.sp)
    val Badge = TextStyle(fontSize = 10.sp, lineHeight = 14.sp)
    val Tiny = TextStyle(fontSize = 9.sp, lineHeight = 12.sp)
    val Glyph = TextStyle(fontSize = 18.sp, lineHeight = 24.sp)
}

private val AideType = Typography().let { d ->
    fun TextStyle.on(base: TextStyle) = base.merge(this).copy(letterSpacing = 0.sp)
    d.copy(
        displaySmall = IosType.LargeTitle.on(d.displaySmall),
        headlineLarge = IosType.LargeTitle.on(d.headlineLarge),
        headlineMedium = IosType.Title1.on(d.headlineMedium),
        headlineSmall = IosType.Title2.on(d.headlineSmall),
        titleLarge = IosType.Title3.on(d.titleLarge),
        titleMedium = IosType.Headline.on(d.titleMedium),
        titleSmall = IosType.Subheadline.copy(fontWeight = FontWeight.SemiBold).on(d.titleSmall),
        bodyLarge = IosType.Body.on(d.bodyLarge),
        bodyMedium = IosType.Subheadline.on(d.bodyMedium),
        bodySmall = IosType.Footnote.on(d.bodySmall),
        labelLarge = IosType.Subheadline.copy(fontWeight = FontWeight.SemiBold).on(d.labelLarge),
        labelMedium = IosType.Caption.copy(fontWeight = FontWeight.SemiBold).on(d.labelMedium),
        labelSmall = IosType.Caption.on(d.labelSmall),
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AideTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val k = if (dark) DarkTokens else LightTokens
    CompositionLocalProvider(LocalAideTokens provides k) {
        MaterialTheme(colorScheme = scheme(dark, k), typography = AideType) {
            // Text with no colour of its own is the page's text colour: the pages sit on the page's ground, on a Scaffold
            // with no colour of its own, which gives its content none (else black, also on the dark page).
            CompositionLocalProvider(
                LocalContentColor provides MaterialTheme.colorScheme.onBackground,
                LocalIndication provides Highlight(k.pressed), LocalRippleConfiguration provides null, content = content,
            )
        }
    }
}
