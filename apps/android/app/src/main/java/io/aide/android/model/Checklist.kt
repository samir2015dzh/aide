package io.aide.android.model

import io.aide.android.ui.t

/**
 * Markdown stage checklist parser (工单 #209) and scoped auto-allow trace helpers (工单 #210).
 */
enum class ChecklistState { Pending, InProgress, Completed }

data class ChecklistItem(
    val text: String,
    val state: ChecklistState,
)

data class StageChecklist(val items: List<ChecklistItem>) {
    val completed: Int get() = items.count { it.state == ChecklistState.Completed }
    val inProgress: Int get() = items.count { it.state == ChecklistState.InProgress }
    val total: Int get() = items.size
    val allDone: Boolean get() = total > 0 && completed == total
}

private val checklistLineRegex = Regex("""^(\s*)(?:[-*+]|\d+[.)])\s+\[([ /xX])]\s+(.+?)\s*$""")
private val checklistFenceRegex = Regex("""^\s{0,3}(`{3,}|~{3,})(.*)$""")
private val checklistHeadingOrRuleRegex = Regex("""^\s{0,3}(?:#{1,6}\s+.*|(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})$""")

private data class RawChecklistEntry(
    val indent: Int,
    val section: Int,
    val text: String,
    val state: ChecklistState,
)

/**
 * Parses Markdown task checklists (`- [ ]`, `- [/]`, `- [x]`), ignoring fenced code blocks and
 * keeping leaf items only (parent items that have indented checklist children are excluded).
 */
fun parseStageChecklist(markdown: String): StageChecklist {
    if (markdown.isBlank()) return StageChecklist(emptyList())
    val lines = markdown.replace("\r\n", "\n").replace('\r', '\n').split('\n')
    val raw = mutableListOf<RawChecklistEntry>()
    var fenceChar: Char? = null
    var fenceLen = 0
    var section = 0

    for (line in lines) {
        if (fenceChar != null) {
            val trimmed = line.trim()
            if (trimmed.length >= fenceLen && trimmed.all { it == fenceChar }) {
                fenceChar = null
                fenceLen = 0
            }
            continue
        }
        val fm = checklistFenceRegex.matchEntire(line)
        if (fm != null) {
            val marker = fm.groupValues[1]
            val info = fm.groupValues[2]
            if (!(marker[0] == '`' && info.contains('`'))) {
                fenceChar = marker[0]
                fenceLen = marker.length
                continue
            }
        }
        if (checklistHeadingOrRuleRegex.matches(line)) {
            section++
            continue
        }
        val m = checklistLineRegex.matchEntire(line) ?: continue
        val indent = m.groupValues[1].fold(0) { acc, c -> acc + if (c == '\t') 4 else 1 }
        val mark = m.groupValues[2][0]
        val state = when (mark) {
            'x', 'X' -> ChecklistState.Completed
            '/' -> ChecklistState.InProgress
            else -> ChecklistState.Pending
        }
        val text = m.groupValues[3].trim()
        if (text.isNotEmpty()) {
            raw += RawChecklistEntry(indent = indent, section = section, text = text, state = state)
        }
    }

    if (raw.isEmpty()) return StageChecklist(emptyList())
    val leaves = raw.filterIndexed { idx, cur ->
        val next = raw.getOrNull(idx + 1)
        !(next != null && next.section == cur.section && next.indent > cur.indent)
    }.map { ChecklistItem(text = it.text, state = it.state) }
    return StageChecklist(leaves)
}

/** Extracts the latest non-empty stage checklist from a conversation's assistant replies / live draft (工单 #209). */
fun extractStageChecklist(items: List<Item>): StageChecklist? {
    val draft = items.lastOrNull() as? Item.Draft
    if (draft != null) {
        val parsed = parseStageChecklist(draft.text)
        if (parsed.items.isNotEmpty()) return parsed
    }
    for (i in items.indices.reversed()) {
        val a = items[i] as? Item.Agent ?: continue
        val parsed = parseStageChecklist(a.text)
        if (parsed.items.isNotEmpty()) return parsed
    }
    return null
}

/** Formats scoped read-only auto-allow decision trace on tool calls (工单 #210). */
fun autoAllowTraceLabel(reason: String): String? {
    val trimmed = reason.trim()
    return when {
        trimmed.startsWith("session-allow:") -> {
            val detail = trimmed.removePrefix("session-allow:").trim()
            if (detail.isNotEmpty()) t("Auto-allowed · session · $detail", "自动放行 · 本会话同类 · $detail")
            else t("Auto-allowed · session", "自动放行 · 本会话同类")
        }
        trimmed.startsWith("auto-allow:") -> {
            val detail = trimmed.removePrefix("auto-allow:").trim()
            if (detail.isNotEmpty()) t("Auto-allowed · $detail", "自动放行 · $detail")
            else t("Auto-allowed · once", "自动放行 · 单次只读")
        }
        else -> null
    }
}
