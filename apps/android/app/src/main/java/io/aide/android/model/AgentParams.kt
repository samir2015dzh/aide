package io.aide.android.model

import io.aide.android.api.AgentStatus
import io.aide.android.ui.t

// What a coding agent's new conversation can be started with, as the desktop's @aide/core machines.ts has it: its
// models (an ACP agent's as its sessions found them, 工单 #187 返修), each model's reasoning efforts (工单 #180 C, #197),
// and how they read on the phone's compact composer controls (工单 #203).

/**
 * An agent with the models its lists offer (工单 #187 返修): its machine-wide models; or, for an agent whose models
 * the machine keeps by where they were found (Antigravity's model catalogs: none machine-wide), the latest list one of
 * them found, and the model it then ran as its own when it names none. Without this the phone's model and effort
 * choices showed none of the models its sessions offered (工单 #203).
 */
fun withCatalogModels(a: AgentStatus?): AgentStatus? {
    if (a == null || a.models.isNotEmpty() || a.modelCatalogs.isEmpty()) return a
    val known = a.modelCatalogs.filter { it.state == "known" && it.models.isNotEmpty() }
    if (known.isEmpty()) return a
    val latest = known.reduce { x, y -> if (y.observedAtUnixMs > x.observedAtUnixMs) y else x }
    val own = a.own?.let { o -> if (o.model.isNotEmpty()) o else o.copy(model = latest.defaultModel.ifEmpty { latest.currentModel }) }
    return a.copy(models = latest.models, own = own)
}

/**
 * The reasoning efforts a conversation of the agent can take with model ("": the model it runs when none is chosen,
 * 工单 #180 C: the machine's default for it, else the agent's own — an alias or the specific model it resolves to).
 * When the default is not among its models, any listed model's (as aided checks a session's effort then); a chosen
 * model not listed, none.
 */
fun modelEfforts(a: AgentStatus?, model: String = ""): List<String> {
    if (a == null) return emptyList()
    val id = model.ifEmpty { a.defaults?.model.orEmpty().ifEmpty { a.own?.model.orEmpty() } }
    val m = if (id.isEmpty()) null else a.models.firstOrNull { it.id == id || it.resolved == id }
    if (m != null) return m.efforts
    return if (model.isNotEmpty()) emptyList() else a.models.flatMap { it.efforts }.distinct()
}

/** The effort kept when the model changes to model: the same one where that model takes it, else its default. */
fun effortFor(a: AgentStatus?, model: String, effort: String): String = if (effort in modelEfforts(a, model)) effort else ""

/** A reasoning effort as people call it (the desktop's firstrun prepare.efforts); one not known, by its own name. */
fun effortLabel(e: String): String = when (e) {
    "off" -> t("Off", "关闭")
    "none" -> t("None", "不思考")
    "minimal" -> t("Minimal", "最低")
    "low" -> t("Low", "低")
    "medium" -> t("Medium", "中")
    "high" -> t("High", "高")
    "xhigh", "extra_high" -> t("Extra High", "超高")
    "max" -> t("Max", "最高")
    "ultra" -> t("Ultra", "极限")
    else -> e
}

/** An effort as small as the composer's mark beside its gauge shows it (工单 #203); "" for the default. */
fun effortMark(e: String): String = when (e) {
    "" -> ""
    "minimal" -> t("Min", "最低")
    "medium" -> t("Med", "中")
    "xhigh", "extra_high" -> t("XHigh", "超高")
    else -> effortLabel(e).take(6)
}

/** Words naming a model's maker or what it is, never what sets one model apart from another. */
private val makerWords = setOf("gemini", "gemma", "claude", "gpt", "deepseek", "kimi", "grok", "qwen", "anthropic", "google", "openai", "models", "model", "preview", "latest")

private fun words(name: String) = name.split(Regex("[^A-Za-z0-9.]+")).filter { it.isNotEmpty() && it.lowercase() !in makerWords }

private fun tagOf(name: String): String {
    val w = words(name)
    val word = w.firstOrNull { x -> x.all { it.isLetter() } } ?: w.firstOrNull() ?: return ""
    return word.replaceFirstChar { it.uppercase() }.take(6)
}

/**
 * A model as small as the composer's mark beside its maker's logo shows it (工单 #203: a very short suffix, so two
 * models are not taken for each other): the word that sets it apart ("gemini-4-carbon" → "Carbon", "Opus 5.5" →
 * "Opus"); with its version when another of among would read the same ("Opus 5.5" beside "Opus 4.1").
 */
fun modelTag(name: String, among: List<String> = emptyList()): String {
    val tag = tagOf(name)
    if (tag.isEmpty() || among.none { it != name && tagOf(it) == tag }) return tag
    val v = words(name).firstOrNull { x -> x.any { it.isDigit() } }?.takeIf { it.length <= 4 } ?: return tag
    return "$tag $v"
}

/**
 * Whose model it is (工单 #203: the maker's mark on the composer's model control), as the app's icons have them:
 * "gemini", "claude", "codex" (OpenAI's), "deepseek", "kimi", "grok", "qwen"; null when it can't be told.
 */
fun modelMaker(id: String): String? {
    val w = id.lowercase().split(Regex("[^a-z0-9.]+")).filter { it.isNotEmpty() }
    return when {
        w.any { it.startsWith("gemini") || it.startsWith("gemma") } -> "gemini"
        w.any { it.startsWith("claude") || it in setOf("opus", "sonnet", "haiku", "fable") } -> "claude"
        w.any { it.startsWith("deepseek") } -> "deepseek"
        w.any { it.startsWith("gpt") || it == "codex" || it == "openai" || Regex("o\\d+").matches(it) } -> "codex"
        w.any { it.startsWith("kimi") || it.startsWith("moonshot") } -> "kimi"
        w.any { it.startsWith("grok") } -> "grok"
        w.any { it.startsWith("qwen") || it.startsWith("qwq") } -> "qwen"
        else -> null
    }
}
