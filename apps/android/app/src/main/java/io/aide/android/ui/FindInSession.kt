package io.aide.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.model.FindHit
import io.aide.android.model.Item
import io.aide.android.model.SessionFeed
import io.aide.android.model.findHits
import io.aide.android.model.findPlaces
import io.aide.android.model.findWords
import io.aide.android.model.startingHit
import io.aide.android.model.stepHit
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext

// 「在会话里查找」 on a session's page: the bar under its header, and the words marked in the rows drawn (the logic is
// model/Find.kt's, over the whole conversation: the parts not read yet are read while it is open).

/** What a row marks: the words, and the hit the person is at when it is in this row. */
data class Found(val words: String, val at: FindHit?)

/** In a row of a conversation being looked through; null anywhere else. */
val LocalFound = compositionLocalOf<Found?> { null }

@Stable
class FindInSession internal constructor(open: Boolean, typed: String) {
    var open by mutableStateOf(open)
    var typed by mutableStateOf(typed)
    val words get() = if (open) findWords(typed) else ""
    internal var hits by mutableStateOf<List<FindHit>>(emptyList())
    /** Which words hits is of. */
    internal var of by mutableStateOf("")
    var at by mutableStateOf<FindHit?>(null)

    /** What the row by key marks. */
    fun found(key: String): Found? = words.ifEmpty { null }?.let { Found(it, at?.takeIf { hit -> hit.key == key }) }
}

/**
 * The find of one session's page. items: the conversation's stored rows; row: the row at the top of the view, null at
 * the conversation's end; go: brings a hit's row into view (the place in it comes into view by itself, FoundText).
 */
@Composable
fun rememberFind(id: String, feed: SessionFeed, items: List<Item>, from: Long, earlier: SessionFeed.Earlier, row: () -> Int?, go: suspend (FindHit) -> Unit): FindInSession {
    val find = rememberSaveable(id, saver = androidx.compose.runtime.saveable.listSaver({ listOf(it.open, it.typed) }, { FindInSession(it[0] as Boolean, it[1] as String) })) { FindInSession(false, "") }
    // The replies' words as they read, kept while the page is open: the conversation is looked through at each letter.
    val read = remember(id) { ConcurrentHashMap<String, List<String>>() }
    val words = find.words
    LaunchedEffect(words, items) {
        val hits = withContext(Dispatchers.Default) { findHits(items, words, read) { ensureActive() } }
        // The same words stay where they are while the conversation grows at either end; others start from there.
        val stays = find.of == words && find.at in hits
        find.hits = hits
        find.of = words
        if (stays) return@LaunchedEffect
        val rows = items.withIndex().associate { (i, it) -> it.key to i }
        find.at = startingHit(hits, rows, find.at?.let { rows[it.key] } ?: row())
    }
    LaunchedEffect(find.at) { find.at?.let { go(it) } }
    LaunchedEffect(words.isEmpty(), from, earlier) {
        if (words.isNotEmpty() && from > 0 && earlier == SessionFeed.Earlier.Idle) feed.reach(1)
    }
    return find
}

/** The bar: what to look for, which of how many, the one before and after, and closing it. */
@Composable
fun FindBar(find: FindInSession, earlier: SessionFeed.Earlier, whole: Boolean, readAgain: () -> Unit) {
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    fun close() { find.open = false; find.at = null }
    BackHandler { close() }
    val n = find.hits.size
    val failed = earlier == SessionFeed.Earlier.Failed
    Row(Modifier.fillMaxWidth().background(aide.bar).padding(start = 12.dp, end = 4.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        IosField(
            find.typed, { find.typed = it }, Modifier.weight(1f).focusRequester(focus), placeholder = t("Find in this session", "在会话里查找"),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
            keyboardActions = KeyboardActions(onSearch = { find.at = stepHit(find.hits, find.at, 1) }),
            trailing = {
                if (find.words.isNotEmpty()) Row(
                    Modifier.padding(start = 8.dp, end = 12.dp).semantics { liveRegion = LiveRegionMode.Polite }.then(if (failed) Modifier.dimPress(onClick = readAgain) else Modifier),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val style = MaterialTheme.typography.labelMedium
                    // The part of the conversation not read yet: on its way, or it could not be read.
                    if (failed) Text(t("Not all read · Retry", "没读全 · 重试"), Modifier.padding(end = 8.dp), style = style, color = Warning, maxLines = 1)
                    else if (!whole) ActivityIndicator(Modifier.padding(end = 8.dp), size = 12.dp)
                    if (n > 0) Text("${find.hits.indexOf(find.at) + 1}/$n", style = style, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
                    else if (whole && find.of == find.words) Text(t("None", "没有"), style = style, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
                }
            },
        )
        BarButton(onClick = { find.at = stepHit(find.hits, find.at, -1) }, enabled = n > 0) { Icon(AideIcons.ChevronUp, t("Previous", "上一处")) }
        BarButton(onClick = { find.at = stepHit(find.hits, find.at, 1) }, enabled = n > 0) { Icon(AideIcons.ChevronDown, t("Next", "下一处")) }
        BarButton(onClick = { close() }) { Icon(AideIcons.Close, t("Close find", "关闭查找")) }
    }
}

/** text with the words looked for marked, the one the person is at stronger. */
@Composable
private fun marked(text: AnnotatedString, places: List<IntRange>, now: IntRange?): AnnotatedString {
    val hit = SpanStyle(background = aide.orange.copy(alpha = 0.4f))
    val current = SpanStyle(background = aide.orange, color = aide.onCaution)
    return remember(text, places, now, hit, current) {
        buildAnnotatedString {
            append(text)
            places.forEach { addStyle(if (it == now) current else hit, it.first, it.last + 1) }
        }
    }
}

/**
 * A text of a conversation's row; index: which of the row's texts it is (model/Find.kt's). Looked through, it marks the
 * words, shows all its lines if they are in it, and brings the place the person is at into view.
 */
@Composable
fun FoundText(text: AnnotatedString, index: Int, style: TextStyle, color: Color, modifier: Modifier = Modifier, maxLines: Int = Int.MAX_VALUE, onTextLayout: (TextLayoutResult) -> Unit = {}) {
    val found = LocalFound.current
    val places = remember(text, found?.words) { found?.let { findPlaces(text.text, it.words) }.orEmpty() }
    if (places.isEmpty()) return Text(text, modifier, style = style, color = color, maxLines = maxLines, overflow = TextOverflow.Ellipsis, onTextLayout = onTextLayout)
    val now = found?.at?.takeIf { it.text == index }?.let { places.getOrNull(it.nth) }
    val into = remember { BringIntoViewRequester() }
    var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
    val around = with(LocalDensity.current) { 96.dp.toPx() }
    LaunchedEffect(now, layout != null) {
        val l = layout ?: return@LaunchedEffect
        if (now == null || now.last >= l.layoutInput.text.length) return@LaunchedEffect
        val r = l.getBoundingBox(now.first)
        into.bringIntoView(Rect(r.left, r.top - around, l.getBoundingBox(now.last).right.coerceAtLeast(r.right), r.bottom + around))
    }
    Text(marked(text, places, now), modifier.bringIntoViewRequester(into), style = style, color = color, onTextLayout = { layout = it; onTextLayout(it) })
}
