package io.aide.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.ui.graphics.Brush
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.aide.android.model.MdAlign
import io.aide.android.model.MdBlock
import io.aide.android.model.MdInline
import io.aide.android.model.parseInlineMarkdown
import io.aide.android.model.parseMarkdownBlocks
import io.aide.android.model.textCount
import kotlinx.coroutines.delay

/**
 * Fluent 2 Markdown renderer for Android conversations and long reports (工单 #132 / #106).
 * Renders structured headings, crisp bold/italic/inline-code hierarchy, lists, blockquotes,
 * copyable fenced code blocks, and horizontally scrollable aligned GFM tables.
 */
@Composable
fun MarkdownText(
    text: String,
    modifier: Modifier = Modifier,
    color: Color = MaterialTheme.colorScheme.onSurface,
    selectable: Boolean = true,
) {
    val blocks = remember(text) { parseMarkdownBlocks(text) }
    val content: @Composable () -> Unit = {
        Column(modifier, verticalArrangement = Arrangement.spacedBy(10.dp)) {
            BlockViews(blocks, color, 0)
        }
    }
    if (selectable) SelectionContainer { content() } else content()
}

/** Blocks one under another; from: which of the whole text's texts their first is (model/Find.kt counts them so). */
@Composable
private fun BlockViews(blocks: List<MdBlock>, color: Color, from: Int) {
    var at = from
    blocks.forEach { block ->
        MarkdownBlockView(block, color, at)
        at += block.textCount()
    }
}

@Composable
private fun MarkdownBlockView(block: MdBlock, textColor: Color, at: Int) {
    val inlineCodeBg = aide.fill2
    val linkColor = aide.accentText
    when (block) {
        is MdBlock.Heading -> {
            val style = when (block.level) {
                1 -> TextStyle(fontSize = 21.sp, lineHeight = 29.sp, fontWeight = FontWeight.Bold)
                2 -> TextStyle(fontSize = 18.sp, lineHeight = 26.sp, fontWeight = FontWeight.Bold)
                3 -> TextStyle(fontSize = 16.5.sp, lineHeight = 24.sp, fontWeight = FontWeight.SemiBold)
                else -> TextStyle(fontSize = 15.5.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold)
            }
            Column(Modifier.padding(top = if (block.level <= 2) 6.dp else 4.dp)) {
                FoundText(
                    text = buildInlineAnnotated(block.text, textColor, inlineCodeBg, linkColor, baseBold = true),
                    index = at,
                    style = style,
                    color = textColor,
                )
                if (block.level == 1) {
                    Spacer(Modifier.height(6.dp))
                    Hairline()
                }
            }
        }
        is MdBlock.Paragraph -> {
            FoundText(
                text = buildInlineAnnotated(block.text, textColor, inlineCodeBg, linkColor),
                index = at,
                style = TextStyle(fontSize = 16.sp, lineHeight = 25.sp),
                color = textColor,
            )
        }
        is MdBlock.CodeBlock -> MarkdownCodeBlock(block.language, block.code, at)
        is MdBlock.BlockQuote -> {
            val shape = RoundedCornerShape(topEnd = Radius.Md, bottomEnd = Radius.Md)
            Row(
                Modifier
                    .fillMaxWidth()
                    .height(IntrinsicSize.Min)
                    .clip(shape)
                    .background(aide.fill),
            ) {
                Box(Modifier.width(3.dp).fillMaxHeight().background(aide.accent))
                Column(
                    Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    val muted = MaterialTheme.colorScheme.onSurfaceVariant
                    BlockViews(block.blocks, muted, at)
                }
            }
        }
        is MdBlock.ListBlock -> {
            Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                var text = at
                block.items.forEach { item ->
                    val itemAt = text
                    text += 1 + item.blocks.sumOf { it.textCount() }
                    val indent = (item.level * 16).dp
                    Row(
                        Modifier.fillMaxWidth().padding(start = indent),
                        verticalAlignment = Alignment.Top,
                    ) {
                        if (item.checked != null) {
                            Box(
                                Modifier
                                    .padding(top = 4.dp, end = 8.dp)
                                    .size(16.dp)
                                    .clip(RoundedCornerShape(4.dp))
                                    .then(
                                        if (item.checked) Modifier.background(aide.accent)
                                        else Modifier.border(1.5.dp, aide.controlStrong, RoundedCornerShape(4.dp)),
                                    ),
                                contentAlignment = Alignment.Center,
                            ) {
                                if (item.checked) Icon(CheckMark, null, Modifier.size(11.dp), tint = aide.onAccent)
                            }
                        } else {
                            val marker = if (item.number != null) "${item.number}." else when (item.level) {
                                0 -> "•"
                                1 -> "◦"
                                else -> "▪"
                            }
                            Text(
                                text = marker,
                                style = TextStyle(fontSize = 15.sp, lineHeight = 25.sp, fontWeight = FontWeight.SemiBold),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.widthIn(min = 20.dp).padding(end = 6.dp),
                            )
                        }
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            FoundText(
                                text = buildInlineAnnotated(item.text, textColor, inlineCodeBg, linkColor),
                                index = itemAt,
                                style = TextStyle(fontSize = 16.sp, lineHeight = 25.sp),
                                color = textColor,
                            )
                            // Blocks nested in the item, e.g. an indented fenced code block (审计 A).
                            BlockViews(item.blocks, textColor, itemAt + 1)
                        }
                    }
                }
            }
        }
        is MdBlock.Table -> MarkdownTableView(block, textColor, inlineCodeBg, linkColor, at)
        MdBlock.Rule -> Hairline(Modifier.padding(vertical = 4.dp))
    }
}

@Composable
private fun MarkdownCodeBlock(language: String, code: String, at: Int) {
    val context = LocalContext.current
    var copied by remember(code) { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1500)
            copied = false
        }
    }
    val shape = RoundedCornerShape(Radius.Md)
    Column(
        Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(aide.inset)
            .border(1.dp, aide.controlBorder, shape),
    ) {
        Row(
            Modifier
                .fillMaxWidth()
                .background(aide.fill)
                .padding(start = 12.dp, end = 6.dp, top = 5.dp, bottom = 5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = language.ifEmpty { "code" },
                style = TextStyle(fontSize = 12.sp, fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Medium),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.weight(1f),
            )
            Row(
                Modifier
                    .clip(RoundedCornerShape(Radius.Sm))
                    .clickable {
                        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        cm?.setPrimaryClip(ClipData.newPlainText("code", code))
                        copied = true
                    }
                    .padding(horizontal = 8.dp, vertical = 3.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                if (copied) Icon(CheckMark, null, Modifier.size(13.dp), tint = aide.greenText)
                Text(
                    text = if (copied) t("Copied", "已复制") else t("Copy", "复制"),
                    style = TextStyle(fontSize = 12.sp, fontWeight = FontWeight.SemiBold),
                    color = if (copied) aide.greenText else aide.accentText,
                )
            }
        }
        Hairline()
        Box(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 10.dp)) {
            FoundText(
                text = remember(code) { AnnotatedString(code) },
                index = at,
                style = TextStyle(fontSize = 13.5.sp, lineHeight = 20.sp, fontFamily = FontFamily.Monospace),
                color = MaterialTheme.colorScheme.onSurface,
            )
        }
    }
}

/**
 * GFM table with aligned columns, distinct header background, column dividers and subtle zebra
 * striping (工单 #132 补充). Columns are fitted to the width the conversation gives the table
 * (工单 #271): it fills that width, and long text wraps inside its column instead of pushing the
 * right-hand columns off screen. Only a table whose columns cannot fit even at their narrowest
 * scrolls sideways, and then it says so: the cut edge fades and a line under the table tells to
 * swipe.
 */
@Composable
private fun MarkdownTableView(
    table: MdBlock.Table,
    textColor: Color,
    inlineCodeBg: Color,
    linkColor: Color,
    at: Int,
) {
    val cols = table.headers.size
    if (cols == 0) return
    val shape = RoundedCornerShape(Radius.Md)
    val allRows = remember(table) { listOf(table.headers) + table.rows }
    val headerBg = aide.fill2
    // Half the quiet fill's own alpha. copy(alpha = …) sets the alpha outright, and the old
    // aide.fill.copy(alpha = 0.45f) turned a 6% tint into a 45% grey band in light mode (#271).
    val stripeBg = aide.fill.copy(alpha = aide.fill.alpha * 0.45f)
    val sepColor = aide.separator
    val borderColor = aide.controlBorder
    val fadeColor = aide.card
    val scroll = rememberScrollState()

    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        BoxWithConstraints(
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(aide.card)
                .border(1.dp, borderColor, shape),
        ) {
            val viewportPx = if (constraints.hasBoundedWidth) constraints.maxWidth else Constraints.Infinity
            Box(Modifier.horizontalScroll(scroll)) {
                val totalRows = allRows.size
                // Children, in order: one background strip per row, then every cell, then the row and
                // column dividers. Every measurable below is measured exactly once per measure pass —
                // Compose throws IllegalStateException on a second measure() of the same child, which the
                // previous "re-measure shorter cells to row height" pass did whenever one cell in a row
                // wrapped and another did not (审计 A / #132). Row backgrounds are separate strips sized to
                // the final row height, so cells never need a second measurement to fill their row.
                Layout(
                    content = {
                        allRows.forEachIndexed { r, _ ->
                            val rowBg = when {
                                r == 0 -> headerBg
                                r % 2 == 0 -> stripeBg
                                else -> Color.Transparent
                            }
                            Box(Modifier.background(rowBg))
                        }
                        allRows.forEachIndexed { r, row ->
                            val isHeader = r == 0
                            row.forEachIndexed { c, cell ->
                                val align = when (table.alignments.getOrElse(c) { MdAlign.Left }) {
                                    MdAlign.Center -> TextAlign.Center
                                    MdAlign.Right -> TextAlign.End
                                    MdAlign.Left -> TextAlign.Start
                                }
                                val boxAlign = when (table.alignments.getOrElse(c) { MdAlign.Left }) {
                                    MdAlign.Center -> Alignment.TopCenter
                                    MdAlign.Right -> Alignment.TopEnd
                                    MdAlign.Left -> Alignment.TopStart
                                }
                                Box(
                                    Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                                    contentAlignment = boxAlign,
                                ) {
                                    FoundText(
                                        index = at + r * cols + c,
                                        text = buildInlineAnnotated(cell, textColor, inlineCodeBg, linkColor, baseBold = isHeader),
                                        // The conversation's reading size (paragraphs are 16/25), a touch tighter
                                        // in a grid so a cell's lines stay together.
                                        style = TextStyle(
                                            fontSize = 15.sp,
                                            lineHeight = 23.sp,
                                            fontWeight = if (isHeader) FontWeight.Bold else FontWeight.Normal,
                                            textAlign = align,
                                        ),
                                        color = textColor,
                                    )
                                }
                            }
                        }
                        // Horizontal row dividers (totalRows - 1)
                        repeat((totalRows - 1).coerceAtLeast(0)) { r ->
                            Box(Modifier.background(if (r == 0) borderColor else sepColor))
                        }
                        // Vertical column dividers (cols - 1)
                        repeat((cols - 1).coerceAtLeast(0)) {
                            Box(Modifier.background(sepColor))
                        }
                    },
                ) { measurables, _ ->
                    val cellStart = totalRows
                    val cellCount = totalRows * cols
                    val hDivStart = cellStart + cellCount
                    val hDivCount = (totalRows - 1).coerceAtLeast(0)
                    val vDivStart = hDivStart + hDivCount
                    val minColPx = 72.dp.roundToPx()
                    val maxColPx = 360.dp.roundToPx()
                    val comfortColPx = 160.dp.roundToPx()
                    val strokePx = 1.dp.roundToPx().coerceAtLeast(1)
                    val headerStrokePx = 1.5.dp.roundToPx().coerceAtLeast(1)

                    // Pass 1 (intrinsics only, no measure): each column's natural width (its widest cell
                    // on one line) and its narrowest (its longest unbreakable word), then fit them to the
                    // viewport.
                    val natural = IntArray(cols) { minColPx }
                    val narrowest = IntArray(cols) { minColPx }
                    for (r in 0 until totalRows) {
                        for (c in 0 until cols) {
                            val m = measurables[cellStart + r * cols + c]
                            val nat = m.maxIntrinsicWidth(Constraints.Infinity).coerceIn(minColPx, maxColPx)
                            if (nat > natural[c]) natural[c] = nat
                            val low = m.minIntrinsicWidth(Constraints.Infinity).coerceIn(minColPx, maxColPx)
                            if (low > narrowest[c]) narrowest[c] = low
                        }
                    }
                    val colWidths = fitTableColumns(natural, narrowest, viewportPx, comfortColPx)
                    val totalWidth = colWidths.sum()

                    // Pass 2: measure every cell exactly once at its column width; a row is as tall as its
                    // tallest cell. Shorter cells keep their own height (content is top-aligned anyway) and
                    // the row background strip below fills the rest.
                    val rowHeights = IntArray(totalRows)
                    val cellPlaceables = List(cellCount) { idx ->
                        val c = idx % cols
                        val p = measurables[cellStart + idx].measure(Constraints(minWidth = colWidths[c], maxWidth = colWidths[c]))
                        val r = idx / cols
                        if (p.height > rowHeights[r]) rowHeights[r] = p.height
                        p
                    }
                    val totalHeight = rowHeights.sum()

                    // Pass 3: row backgrounds and dividers, each measured once at its final size.
                    val rowBgs = List(totalRows) { r ->
                        measurables[r].measure(Constraints.fixed(totalWidth, rowHeights[r]))
                    }
                    val hDivs = List(hDivCount) { r ->
                        val h = if (r == 0) headerStrokePx else strokePx
                        measurables[hDivStart + r].measure(Constraints.fixed(totalWidth, h))
                    }
                    val vDivs = List((cols - 1).coerceAtLeast(0)) { c ->
                        measurables[vDivStart + c].measure(Constraints.fixed(strokePx, totalHeight))
                    }

                    layout(totalWidth, totalHeight) {
                        var y = 0
                        for (r in 0 until totalRows) {
                            rowBgs[r].placeRelative(0, y)
                            var x = 0
                            for (c in 0 until cols) {
                                cellPlaceables[r * cols + c].placeRelative(x, y)
                                x += colWidths[c]
                            }
                            y += rowHeights[r]
                        }
                        y = 0
                        for (r in 0 until hDivs.size) {
                            y += rowHeights[r]
                            hDivs[r].placeRelative(0, y - hDivs[r].height)
                        }
                        var vx = 0
                        for (c in 0 until vDivs.size) {
                            vx += colWidths[c]
                            vDivs[c].placeRelative(vx, 0)
                        }
                    }
                }
            }
            // The cut edges fade while there is more to scroll to that side.
            val fade = Modifier.width(28.dp).fillMaxHeight()
            Box(Modifier.matchParentSize()) {
                if (scroll.canScrollBackward) {
                    Box(fade.align(Alignment.CenterStart).background(Brush.horizontalGradient(listOf(fadeColor, fadeColor.copy(alpha = 0f)))))
                }
                if (scroll.canScrollForward) {
                    Box(fade.align(Alignment.CenterEnd).background(Brush.horizontalGradient(listOf(fadeColor.copy(alpha = 0f), fadeColor))))
                }
            }
        }
        if (scroll.maxValue > 0) {
            Text(
                t("Wide table: swipe sideways to see every column", "表格较宽，左右滑动查看全部列"),
                style = TextStyle(fontSize = 12.sp, lineHeight = 16.sp),
                color = aide.faint,
            )
        }
    }
}

/**
 * Column widths for a table that has [viewport] pixels (CSS automatic table layout, simplified):
 * a table whose natural widths fit is widened to fill the viewport in proportion; one that does
 * not gets each column its narrowest width plus a share of what is left, in proportion to how
 * much more it would like. Only when even the narrowest widths overflow does the table get wider
 * than the viewport (and scroll), and then each column keeps at least [comfort] where its text
 * wants it, so a many-column table is not a set of slivers. An unbounded viewport keeps the
 * natural widths.
 */
internal fun fitTableColumns(natural: IntArray, narrowest: IntArray, viewport: Int, comfort: Int): IntArray {
    val cols = natural.size
    val low = IntArray(cols) { minOf(narrowest[it], natural[it]) }
    if (viewport == Constraints.Infinity || cols == 0) return natural.copyOf()
    val naturalSum = natural.sum()
    if (naturalSum <= viewport) {
        val out = natural.copyOf()
        var extra = viewport - naturalSum
        for (c in 0 until cols) {
            val add = if (c == cols - 1) extra else (viewport - naturalSum).toLong().times(natural[c]).div(naturalSum).toInt()
            out[c] += add
            extra -= add
        }
        return out
    }
    val lowSum = low.sum()
    if (lowSum >= viewport) {
        return IntArray(cols) { maxOf(low[it], minOf(natural[it], comfort)) }
    }
    val out = low.copyOf()
    val want = IntArray(cols) { natural[it] - low[it] }
    val wantSum = want.sum()
    var left = viewport - lowSum
    for (c in 0 until cols) {
        val add = if (c == cols - 1) left else (viewport - lowSum).toLong().times(want[c]).div(wantSum).toInt()
        out[c] += add
        left -= add
    }
    return out
}

@Composable
private fun safeLinkListener(): androidx.compose.ui.text.LinkInteractionListener {
    val uriHandler = androidx.compose.ui.platform.LocalUriHandler.current
    return remember(uriHandler) {
        androidx.compose.ui.text.LinkInteractionListener { link ->
            val url = (link as? LinkAnnotation.Url)?.url ?: return@LinkInteractionListener
            val scheme = runCatching { android.net.Uri.parse(url).scheme?.lowercase() }.getOrNull()
            if (scheme == "http" || scheme == "https") {
                runCatching { uriHandler.openUri(url) }
            }
        }
    }
}

@Composable
private fun buildInlineAnnotated(
    text: String,
    textColor: Color,
    inlineCodeBg: Color,
    linkColor: Color,
    baseBold: Boolean = false,
): AnnotatedString {
    val linkListener = safeLinkListener()
    return remember(text, textColor, inlineCodeBg, linkColor, baseBold, linkListener) {
        buildAnnotatedString {
            appendInlineNodes(parseInlineMarkdown(text), textColor, inlineCodeBg, linkColor, baseBold, linkListener)
        }
    }
}

private fun AnnotatedString.Builder.appendInlineNodes(
    nodes: List<MdInline>,
    textColor: Color,
    inlineCodeBg: Color,
    linkColor: Color,
    baseBold: Boolean,
    linkListener: androidx.compose.ui.text.LinkInteractionListener,
) {
    for (node in nodes) {
        when (node) {
            is MdInline.Text -> append(node.text)
            is MdInline.Bold -> withStyle(SpanStyle(fontWeight = FontWeight.Bold, color = textColor)) {
                appendInlineNodes(node.children, textColor, inlineCodeBg, linkColor, true, linkListener)
            }
            is MdInline.Italic -> withStyle(SpanStyle(fontStyle = FontStyle.Italic)) {
                appendInlineNodes(node.children, textColor, inlineCodeBg, linkColor, baseBold, linkListener)
            }
            is MdInline.Strike -> withStyle(SpanStyle(textDecoration = TextDecoration.LineThrough)) {
                appendInlineNodes(node.children, textColor, inlineCodeBg, linkColor, baseBold, linkListener)
            }
            is MdInline.Code -> withStyle(
                SpanStyle(
                    fontFamily = FontFamily.Monospace,
                    fontSize = 14.sp,
                    background = inlineCodeBg,
                    fontWeight = if (baseBold) FontWeight.SemiBold else FontWeight.Normal,
                    color = textColor,
                ),
            ) {
                append(node.shown)
            }
            is MdInline.Picture -> withStyle(SpanStyle(color = textColor.copy(alpha = 0.6f))) {
                append(node.shown)
            }
            is MdInline.Link -> withLink(
                LinkAnnotation.Url(
                    url = node.url,
                    styles = TextLinkStyles(
                        style = SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline),
                    ),
                    linkInteractionListener = linkListener,
                ),
            ) {
                append(node.label)
            }
        }
    }
}
