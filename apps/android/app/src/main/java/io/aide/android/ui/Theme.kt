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

// Fluent design tokens for Android (工单 #106 / #109), matching Desktop (#107):
// Accent fill #0078d4 (white text 4.53:1 in both light and dark), contrast-safe darkened text shades
// (#005a9e light / #2899f5 dark; #0e700e green text, #8a5100 caution text, #c50f1f error text),
// rounded Fluent geometry (control 10dp, card/flyout 16dp, bubble 18dp + 6dp tail, sheet/dialog 24dp),
// and Fluent decelerate motion (150 / 200 / 250ms, cubic-bezier(0.1, 0.9, 0.2, 1)).

/** Status text colours with >= 4.5:1 contrast on page and card surfaces (工单 #106). */
val Positive: Color @Composable @ReadOnlyComposable get() = LocalAideTokens.current.greenText
val Warning: Color @Composable @ReadOnlyComposable get() = LocalAideTokens.current.orangeText
val BrandCyan: Color @Composable @ReadOnlyComposable get() = LocalAideTokens.current.blue

/**
 * Fluent Design surface, border, fill and semantic tokens for Android (工单 #106).
 * Vivid status fills (green / orange / red / accent) are paired with contrast-checked text tokens
 * (greenText / orangeText / redText / blue / blueOnSubtle) so every piece of readable text meets >= 4.5:1.
 */
@Immutable
data class AideTokens(
    /** Primary Fluent accent fill (#0078d4): filled buttons, active indicators, sent bubbles. */
    val accent: Color,
    /** Pressed Fluent accent fill (#106ebe). */
    val accentPressed: Color,
    /** Sent message bubble fill (#0078d4) and white text (4.53:1 in light and dark). */
    val bubble: Color,
    val onBubble: Color,
    /** Row divider (#edebe9 light / #3b3a39 dark). */
    val separator: Color,
    /** Control border (#d1d1d1 light / #484644 dark), input bottom accent line, and toggle/check outline. */
    val controlBorder: Color,
    val controlAccentLine: Color,
    val controlStrong: Color,
    /** Neutral subtle fills for quiet pills, secondary chips, and disabled buttons. */
    val fill: Color,
    val fill2: Color,
    /** Card surface (70% acrylic composited on page: #fbfafa light / #282726 dark). */
    val card: Color,
    /** Card & floating panel hairline stroke. */
    val cardEdge: Color,
    /** Sunken block inside a card (code blocks, tool details, nested workbenches). */
    val inset: Color,
    /** Secondary metadata text colour (#605e5c light / #c8c6c4 dark, >= 5.77:1). */
    val faint: Color,
    /** Disabled text & offline/idle dots (#a19f9d light / #797775 dark). */
    val disabled: Color,
    /** Page background (#f3f2f1 light / #1b1a19 dark). */
    val grouped: Color,
    /** Pressed row/control overlay. */
    val pressed: Color,
    /** Acrylic bar surface (app bar, bottom navigation bar). */
    val bar: Color,
    /** Dialog / flyout surface (#ffffff light / #2d2c2b dark). */
    val menu: Color,
    /** Switch off track fill (transparent outlined in Fluent). */
    val switchOff: Color,
    /** Segmented control active pill. */
    val segment: Color,
    /** Link / interactive blue text (#005a9e light 6.35:1 / #2899f5 dark 5.76:1). */
    val blue: Color,
    /** Blue text on blue subtle pill (#005a9e light / #6cb8f6 dark 5.63:1). */
    val blueOnSubtle: Color,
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
    /** Text on #ffb900 caution badge (#201f1e, 9.55:1). */
    val onCaution: Color,
    /** Unselected tab icon & label colour (#605e5c light / #c8c6c4 dark). */
    val gray: Color,
)

private val DarkTokens = AideTokens(
    accent = Color(0xFF0078D4), accentPressed = Color(0xFF106EBE),
    bubble = Color(0xFF0078D4), onBubble = Color.White,
    separator = Color(0xFF2A2F3A),
    controlBorder = Color(0xFF3A4050), controlAccentLine = Color(0xFF8A93A3), controlStrong = Color(0xFFC3CAD6),
    fill = Color(0x14FFFFFF), fill2 = Color(0x1AFFFFFF),
    card = Color(0xFF1D212B), cardEdge = Color(0x12FFFFFF), inset = Color(0xFF171A22),
    faint = Color(0xFFA9B1BF), disabled = Color(0xFF6B7383),
    grouped = Color(0xFF11141C), pressed = Color(0x0FFFFFFF),
    bar = Color(0xF01F232E), menu = Color(0xFF262A36),
    switchOff = Color.Transparent, segment = Color(0xFF2E3341),
    blue = Color(0xFF4CA0E8), blueOnSubtle = Color(0xFF82C0F4), accentSubtle = Color(0x380078D4),
    green = Color(0xFF13A10E), red = Color(0xFFE81123), orange = Color(0xFFFFB900),
    greenText = Color(0xFF54C754), redText = Color(0xFFFF8A8F), orangeText = Color(0xFFF2B24D),
    greenSubtle = Color(0x2913A10E), orangeSubtle = Color(0x29FFB900), redSubtle = Color(0x2EE81123),
    onCaution = Color(0xFF1B1D22), gray = Color(0xFFA9B1BF),
)

private val LightTokens = AideTokens(
    accent = Color(0xFF0078D4), accentPressed = Color(0xFF106EBE),
    bubble = Color(0xFF0078D4), onBubble = Color.White,
    separator = Color(0xFFE4E8EE),
    controlBorder = Color(0xFFD0D6DF), controlAccentLine = Color(0xFF8A93A3), controlStrong = Color(0xFF4A5160),
    fill = Color(0x0F1B2340), fill2 = Color(0x141B2340),
    card = Color(0xFFFCFDFE), cardEdge = Color(0x0F14203C), inset = Color(0xFFF3F6FA),
    faint = Color(0xFF4A5160), disabled = Color(0xFF9AA3B2),
    grouped = Color(0xFFEEF2F7), pressed = Color(0x0D14203C),
    bar = Color(0xF0FFFFFF), menu = Color.White,
    switchOff = Color.Transparent, segment = Color.White,
    blue = Color(0xFF005A9E), blueOnSubtle = Color(0xFF005A9E), accentSubtle = Color(0xFFE3EFFB),
    green = Color(0xFF13A10E), red = Color(0xFFD13438), orange = Color(0xFFFFB900),
    greenText = Color(0xFF0E700E), redText = Color(0xFFC50F1F), orangeText = Color(0xFF8A5100),
    greenSubtle = Color(0xFFDFF3DC), orangeSubtle = Color(0xFFFFF1CC), redSubtle = Color(0xFFFDE7E9),
    onCaution = Color(0xFF1B1D22), gray = Color(0xFF4A5160),
)

/** Elevated surface tokens for sheets and dialogs (Fluent surface level 2). */
fun AideTokens.elevated(dark: Boolean): AideTokens = if (!dark) {
    copy(grouped = Color(0xFFEEF2F7), card = Color.White, inset = Color(0xFFF3F6FA))
} else {
    copy(grouped = Color(0xFF1D212B), card = Color(0xFF262A36), inset = Color(0xFF171A22))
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
    const val Breath = 9000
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
        primary = k.blue, onPrimary = Color.White,
        primaryContainer = k.accentSubtle, onPrimaryContainer = k.blueOnSubtle,
        secondary = Color(0xFFA9B1BF), onSecondary = Color(0xFF11141C),
        secondaryContainer = Color(0xFF262A36), onSecondaryContainer = Color(0xFFEEF1F6),
        tertiary = k.orangeText, onTertiary = k.onCaution,
        tertiaryContainer = k.orangeSubtle, onTertiaryContainer = k.orangeText,
        background = k.grouped, onBackground = Color(0xFFEEF1F6),
        surface = k.grouped, onSurface = Color(0xFFEEF1F6),
        surfaceVariant = k.card, onSurfaceVariant = Color(0xFFA9B1BF),
        surfaceDim = k.grouped, surfaceBright = Color(0xFF2E3341),
        surfaceContainerLowest = k.grouped, surfaceContainerLow = k.card,
        surfaceContainer = k.card, surfaceContainerHigh = k.menu, surfaceContainerHighest = Color(0xFF343A48),
        surfaceTint = Color.Transparent,
        inverseSurface = Color(0xFFEEF1F6), inverseOnSurface = Color(0xFF1B1D22), inversePrimary = Color(0xFF005A9E),
        outline = k.controlBorder, outlineVariant = k.separator,
        error = k.redText, onError = Color.White,
        errorContainer = k.redSubtle, onErrorContainer = k.redText,
        scrim = Color.Black,
    )
} else {
    lightColorScheme(
        primary = k.blue, onPrimary = Color.White,
        primaryContainer = k.accentSubtle, onPrimaryContainer = k.blueOnSubtle,
        secondary = Color(0xFF4A5160), onSecondary = Color.White,
        secondaryContainer = Color(0xFFE4E8EE), onSecondaryContainer = Color(0xFF1B1D22),
        tertiary = k.orangeText, onTertiary = Color.White,
        tertiaryContainer = k.orangeSubtle, onTertiaryContainer = k.orangeText,
        background = k.grouped, onBackground = Color(0xFF1B1D22),
        surface = k.grouped, onSurface = Color(0xFF1B1D22),
        surfaceVariant = k.card, onSurfaceVariant = Color(0xFF4A5160),
        surfaceDim = k.grouped, surfaceBright = Color.White,
        surfaceContainerLowest = Color.White, surfaceContainerLow = k.card,
        surfaceContainer = k.card, surfaceContainerHigh = k.inset, surfaceContainerHighest = Color(0xFFE4E8EE),
        surfaceTint = Color.Transparent,
        inverseSurface = Color(0xFF1B1D22), inverseOnSurface = Color(0xFFEEF1F6), inversePrimary = Color(0xFF4CA0E8),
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
            // Text with no colour of its own is the page's text colour: the pages sit on the mica, on a Scaffold
            // with no colour of its own, which gives its content none (else black, also on the dark page).
            CompositionLocalProvider(
                LocalContentColor provides MaterialTheme.colorScheme.onBackground,
                LocalIndication provides Highlight(k.pressed), LocalRippleConfiguration provides null, content = content,
            )
        }
    }
}
