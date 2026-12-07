package io.aide.android.model

// A finished turn's words and what its reply hands over (工单 #248), as the desktop has them
// (packages/core steps.ts turnTexts / turnCopyText, deliverables.ts replyDeliverables).

/** What was asked of a turn, its messages in order, and its whole reply. */
data class TurnText(val prompt: String, val reply: String)

/**
 * Each finished turn's words, by the key of its reply's last words: a turn that writes several times across its tool
 * calls is one reply (after hermesh #147). A turn ends at its failure, a rollback, the next turn's message, or the next
 * turn's reply; running: the last turn goes on.
 */
fun turnTexts(items: List<Item>, running: Boolean): Map<String, TurnText> {
    val out = LinkedHashMap<String, TurnText>()
    var last: String? = null
    var turnId = ""
    var userTurn = -1
    val asked = mutableListOf<String>()
    val said = mutableListOf<String>()
    fun flush() {
        last?.let { out[it] = TurnText(asked.joinToString("\n\n"), said.joinToString("\n\n")) }
        last = null
        turnId = ""
        userTurn = -1
        asked.clear()
        said.clear()
    }
    for (it in items) when (it) {
        is Item.User -> {
            if (userTurn >= 0 && it.turn != userTurn || said.isNotEmpty() && (userTurn < 0 || it.turn == 0)) flush()
            if (userTurn < 0) userTurn = it.turn
            if (it.text.isNotBlank()) asked += it.text.trim('\n')
        }
        is Item.Agent -> {
            if (turnId.isNotEmpty() && it.turnId.isNotEmpty() && it.turnId != turnId) flush()
            last = it.key
            if (it.turnId.isNotEmpty()) turnId = it.turnId
            if (it.text.isNotBlank()) said += it.text.trim('\n')
        }
        is Item.TurnEnd, is Item.Rollback -> flush()
        else -> {}
    }
    if (!running) flush()
    return out
}

/** A whole turn as one text to paste: what was asked, then the reply, each under its heading. */
fun turnCopyText(turn: TurnText, asked: String, replied: String): String =
    if (turn.prompt.isEmpty()) "$replied\n\n${turn.reply}" else "$asked\n\n${turn.prompt}\n\n$replied\n\n${turn.reply}"

/** A web page (LINK) or a file the agent made (FILE, by the path it wrote) that a reply links to. */
data class Deliverable(val kind: Kind, val target: String, val label: String) {
    enum class Kind { LINK, FILE }
}

private val fileKinds = mapOf(
    "html" to "page", "htm" to "page",
    "md" to "doc", "markdown" to "doc", "txt" to "doc", "rtf" to "doc",
    "pdf" to "pdf",
    "doc" to "office", "docx" to "office", "xls" to "office", "xlsx" to "office", "ppt" to "office", "pptx" to "office", "odt" to "office", "ods" to "office", "odp" to "office",
    "key" to "office", "numbers" to "office", "pages" to "office", "csv" to "office",
    "mp3" to "media", "wav" to "media", "m4a" to "media", "mp4" to "media", "mov" to "media", "webm" to "media",
    "zip" to "package", "tgz" to "package", "gz" to "package", "dmg" to "package", "pkg" to "package", "apk" to "package", "aab" to "package", "ipa" to "package",
    "exe" to "package", "msi" to "package", "deb" to "package", "rpm" to "package",
)
private val repoMeta = Regex("""^(?:agents|claude|gemini|skill|changelog|contributing|code_of_conduct|security|license|copying|readme(?:\.[\w-]+)?)\.(?:md|markdown)$""", RegexOption.IGNORE_CASE)
private val fence = Regex("""^ {0,3}(`{3,}|~{3,})(.*)$""")
private val mdLink = Regex("""(!?)\[((?:\\.|[^\]\\\n])*)\]\(\s*(<[^>\n]*>|[^\s)]+)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)""")

fun baseName(path: String): String = path.trimEnd('/', '\\').split('/', '\\').lastOrNull()?.ifEmpty { null } ?: path

/** What kind of deliverable a file is, by its name ("page", "doc", …), or null for one that is not (source, a picture, a repository's own notes). */
fun deliverableFile(path: String): String? {
    val name = baseName(path)
    val dot = name.lastIndexOf('.')
    if (dot <= 0) return null
    val kind = fileKinds[name.substring(dot + 1).lowercase()]
    return if (kind == "doc" && repoMeta.matches(name)) null else kind
}

private fun withoutFences(text: String): String {
    val kept = mutableListOf<String>()
    var open = ""
    for (line in text.split("\n")) {
        val m = fence.matchEntire(line)
        if (open.isEmpty()) {
            if (m != null && !(m.groupValues[1][0] == '`' && m.groupValues[2].contains('`'))) open = m.groupValues[1] else kept += line
        } else if (m != null && m.groupValues[1][0] == open[0] && m.groupValues[1].length >= open.length && m.groupValues[2].isBlank()) open = ""
    }
    return kept.joinToString("\n")
}

private fun filePath(target: String): String? {
    if (target.startsWith("file://", ignoreCase = true)) {
        return runCatching { java.net.URI(target).path }.getOrNull()?.replace(Regex("""^/([A-Za-z]:/)"""), "$1")
    }
    if (Regex("""^[a-z][\w+.-]*:""", RegexOption.IGNORE_CASE).containsMatchIn(target) && !Regex("""^[A-Za-z]:[\\/]""").containsMatchIn(target)) return null
    return runCatching { java.net.URLDecoder.decode(target.replace("+", "%2B"), "UTF-8") }.getOrDefault(target)
}

/**
 * The files and web pages a reply's words link to as Markdown links, in the order first linked, each once: not
 * pictures (drawn where they are, 工单 #158), not what is in code, not a line cited in a source file.
 */
fun replyDeliverables(text: String): List<Deliverable> {
    val out = mutableListOf<Deliverable>()
    val seen = mutableSetOf<String>()
    val words = withoutFences(text).replace(Regex("`[^`\n]*`"), "")
    for (m in mdLink.findAll(words)) {
        if (m.groupValues[1] == "!") continue
        val target = m.groupValues[3].removePrefix("<").removeSuffix(">")
        val label = m.groupValues[2].replace(Regex("""\\(.)"""), "$1").replace(Regex("[*_`]"), "").trim()
        val it = if (target.startsWith("http://", true) || target.startsWith("https://", true)) {
            val host = runCatching { java.net.URI(target).host }.getOrNull() ?: continue
            Deliverable(Deliverable.Kind.LINK, target, label.ifEmpty { host })
        } else {
            val path = filePath(target) ?: continue
            if (path.startsWith("#") || Regex("""#L?\d+|:\d+(?::\d+)?$""").containsMatchIn(path) || deliverableFile(path) == null) continue
            Deliverable(Deliverable.Kind.FILE, path.substringBefore('#'), baseName(path))
        }
        if (seen.add(it.target)) out += it
    }
    return out
}
