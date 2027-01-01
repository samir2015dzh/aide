package io.aide.android.model

// 「在会话里查找」: words found in an open conversation's data, so that rows not drawn count too, as the desktop's
// (renderer session/findLogic.ts). Each text a row draws apart (a paragraph, a cell, a code block) is looked through
// apart; the page marks the same places in those it draws (ui/FindInSession.kt).

/** A space the page puts around inline code: it is not one that was typed. */
private const val THIN = '\u2009'

private fun folded(c: Char): Char = when (c) {
    '‘', '’', '‚', '‛', '′' -> '\''
    '“', '”', '„', '‟', '″' -> '"'
    else -> c.lowercaseChar()
}

/** What is typed, as it is compared: no case, a curly quote as the straight one. */
fun findWords(typed: String): String = buildString { for (c in typed.trim()) append(folded(c)) }

/** Where words (findWords) are in text, one after the other. */
fun findPlaces(text: String, words: String): List<IntRange> {
    if (words.isEmpty()) return emptyList()
    val at = IntArray(text.length)
    val low = StringBuilder(text.length)
    text.forEachIndexed { i, c -> if (c != THIN) { at[low.length] = i; low.append(folded(c)) } }
    return buildList {
        var i = low.indexOf(words)
        while (i >= 0) {
            add(at[i]..at[i + words.length - 1])
            i = low.indexOf(words, i + words.length)
        }
    }
}

/** One place the words are at: the row, which of the texts it draws, and which of that text's places. */
data class FindHit(val key: String, val text: Int, val nth: Int)

private fun inlineWords(nodes: List<MdInline>, to: StringBuilder) {
    for (n in nodes) when (n) {
        is MdInline.Text -> to.append(n.text)
        is MdInline.Bold -> inlineWords(n.children, to)
        is MdInline.Italic -> inlineWords(n.children, to)
        is MdInline.Strike -> inlineWords(n.children, to)
        is MdInline.Code -> to.append(n.shown)
        is MdInline.Picture -> to.append(n.shown)
        is MdInline.Link -> to.append(n.label)
    }
}

private fun inlineWords(text: String): String = buildString { inlineWords(parseInlineMarkdown(text), this) }

/** The texts a Markdown block draws, in the order it draws them (ui/MarkdownText.kt). */
private fun MdBlock.addWords(to: MutableList<String>) {
    when (this) {
        is MdBlock.Heading -> to += inlineWords(text)
        is MdBlock.Paragraph -> to += inlineWords(text)
        is MdBlock.CodeBlock -> to += code
        is MdBlock.BlockQuote -> blocks.forEach { it.addWords(to) }
        is MdBlock.ListBlock -> items.forEach { item -> to += inlineWords(item.text); item.blocks.forEach { it.addWords(to) } }
        is MdBlock.Table -> (listOf(headers) + rows).forEach { row -> row.mapTo(to, ::inlineWords) }
        MdBlock.Rule -> {}
    }
}

/** How many texts it draws: where those of what comes after it begin. */
fun MdBlock.textCount(): Int = when (this) {
    is MdBlock.Heading, is MdBlock.Paragraph, is MdBlock.CodeBlock -> 1
    is MdBlock.BlockQuote -> blocks.sumOf { it.textCount() }
    is MdBlock.ListBlock -> items.sumOf { item -> 1 + item.blocks.sumOf { it.textCount() } }
    is MdBlock.Table -> headers.size + rows.sumOf { it.size }
    MdBlock.Rule -> 0
}

/** The texts a Markdown text draws. */
fun shownWords(markdown: String): List<String> = buildList { parseMarkdownBlocks(markdown).forEach { it.addWords(this) } }

/**
 * Every place words are at in a conversation's rows, in its order: what was said (the owner's, the agents' and other
 * sessions' messages, what was asked), not the steps of the work. read keeps the Markdown texts read, by their text.
 */
fun findHits(items: List<Item>, words: String, read: MutableMap<String, List<String>> = HashMap(), goOn: () -> Unit = {}): List<FindHit> = buildList {
    if (words.isEmpty()) return@buildList
    for (item in items) {
        goOn()
        val texts = when (item) {
            is Item.User -> listOf(item.text)
            is Item.Agent -> read.getOrPut(item.text) { shownWords(item.text) }
            is Item.Message -> read.getOrPut(item.text) { shownWords(item.text) }
            is Item.Asked -> item.question.items.map { it.text.ifEmpty { it.header } }
            else -> continue
        }
        texts.forEachIndexed { t, text -> findPlaces(text, words).indices.forEach { add(FindHit(item.key, t, it)) } }
    }
}

/**
 * The hit new words start at: the first from row on (the row at the top of the view, or the hit before's); with no row,
 * at the conversation's end, the last. null when there is none.
 */
fun startingHit(hits: List<FindHit>, rows: Map<String, Int>, row: Int?): FindHit? =
    row?.let { from -> hits.firstOrNull { (rows[it.key] ?: -1) >= from } } ?: hits.lastOrNull()

/** The hit d after at (before it, below 0), round the ends. */
fun stepHit(hits: List<FindHit>, at: FindHit?, d: Int): FindHit? =
    if (hits.isEmpty()) null else hits[(hits.indexOf(at) + d).mod(hits.size)]
