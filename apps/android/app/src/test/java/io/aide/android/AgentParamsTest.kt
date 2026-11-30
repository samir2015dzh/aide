package io.aide.android

import io.aide.android.api.AgentDefaults
import io.aide.android.api.AgentModel
import io.aide.android.api.AgentModelCatalog
import io.aide.android.api.AgentStatus
import io.aide.android.api.ConnectClient
import io.aide.android.model.effortFor
import io.aide.android.model.effortLabel
import io.aide.android.model.effortMark
import io.aide.android.model.modelEfforts
import io.aide.android.model.modelMaker
import io.aide.android.model.modelTag
import io.aide.android.model.withCatalogModels
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test
import java.util.Locale

/**
 * 工单 #203 A: the phone's composer takes an agent's models and each model's reasoning efforts as the desktop's
 * @aide/core machines.ts does (withCatalogModels, modelEfforts) — Antigravity's from its sessions' model catalogs, with
 * the efforts #197 reads from its variants — and names them as the desktop does; 工单 #203 B: the marks its compact
 * controls show.
 */
class AgentParamsTest {
    private val carbon = AgentModel("gemini-4-carbon", "Gemini 4 Carbon", efforts = listOf("low", "medium", "high"))
    private val sonnet = AgentModel("claude-sonnet-5-5", "Claude Sonnet 5.5")
    private fun catalog(at: Long, vararg models: AgentModel, state: String = "known", default: String = "gemini-4-carbon") =
        AgentModelCatalog(scope = "aide", source = "acp_session", state = state, models = models.toList(), defaultModel = default, observedAtUnixMs = at)

    // Antigravity names its models only in its sessions (none machine-wide): the latest known catalog's, and the model a
    // new session starts on as its own default; an older, unknown or empty catalog is not taken.
    @Test fun antigravitysModelsAreItsLatestCatalogs() {
        val ag = AgentStatus(
            "antigravity", available = true, own = AgentDefaults(mode = "workspace-write"),
            modelCatalogs = listOf(catalog(100, sonnet, default = "claude-sonnet-5-5"), catalog(300, carbon, sonnet), catalog(400, state = "unknown"), catalog(500, state = "known")),
        )
        val a = withCatalogModels(ag)!!
        assertEquals(listOf("gemini-4-carbon", "claude-sonnet-5-5"), a.models.map { it.id })
        assertEquals(AgentDefaults(model = "gemini-4-carbon", mode = "workspace-write"), a.own)
        // A model it names as its own stays; one with machine-wide models, or no catalog, is as it was.
        assertEquals("claude-sonnet-5-5", withCatalogModels(ag.copy(own = AgentDefaults(model = "claude-sonnet-5-5")))!!.own?.model)
        val claude = AgentStatus("claude", models = listOf(sonnet), modelCatalogs = ag.modelCatalogs)
        assertSame(claude, withCatalogModels(claude))
        assertNull(withCatalogModels(null))
        assertEquals(emptyList<AgentModel>(), withCatalogModels(AgentStatus("antigravity", modelCatalogs = listOf(catalog(1, state = "timeout"))))!!.models)
        // None of its own said: none made up (the desktop's).
        assertNull(withCatalogModels(ag.copy(own = null))!!.own)
    }

    // The efforts of the model chosen; left at its default, its default model's (工单 #180 C) — the screenshot's case:
    // Antigravity on gemini-4-carbon by default offered none on the phone.
    @Test fun effortsFollowTheModel() {
        val a = withCatalogModels(AgentStatus("antigravity", own = AgentDefaults(), modelCatalogs = listOf(catalog(1, carbon, sonnet))))
        assertEquals(listOf("low", "medium", "high"), modelEfforts(a))
        assertEquals(listOf("low", "medium", "high"), modelEfforts(a, "gemini-4-carbon"))
        assertEquals(emptyList<String>(), modelEfforts(a, "claude-sonnet-5-5"))
        assertEquals(emptyList<String>(), modelEfforts(a, "not-listed"))
        assertEquals(emptyList<String>(), modelEfforts(null))
        // A default not among its models: any listed model's, as aided checks it then.
        val other = AgentStatus("codex", models = listOf(AgentModel("a", efforts = listOf("low")), AgentModel("b", efforts = listOf("low", "high"))), defaults = AgentDefaults(model = "gone"))
        assertEquals(listOf("low", "high"), modelEfforts(other))
        // The machine's default for it before the agent's own; an alias by the model it resolves to.
        val aliased = AgentStatus("claude", models = listOf(AgentModel("opus", resolved = "claude-opus-5-5", efforts = listOf("high", "max")), AgentModel("haiku")), defaults = AgentDefaults(model = "claude-opus-5-5"), own = AgentDefaults(model = "haiku"))
        assertEquals(listOf("high", "max"), modelEfforts(aliased))
        // Another model keeps the effort where it takes it, else its default.
        assertEquals("high", effortFor(a, "", "high"))
        assertEquals("", effortFor(a, "claude-sonnet-5-5", "high"))
        assertEquals("", effortFor(a, "gemini-4-carbon", "max"))
    }

    // The efforts in words, as the desktop's firstrun prepare.efforts, and the marks beside the gauge.
    @Test fun effortWords() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        assertEquals(listOf("最低", "低", "中", "高", "超高", "超高", "最高", "极限", "turbo"), listOf("minimal", "low", "medium", "high", "xhigh", "extra_high", "max", "ultra", "turbo").map(::effortLabel))
        assertEquals(listOf("", "低", "中", "高", "超高"), listOf("", "low", "medium", "high", "extra_high").map(::effortMark))
        Locale.setDefault(Locale.US)
        assertEquals(listOf("Minimal", "Low", "Medium", "High", "Extra High", "Max"), listOf("minimal", "low", "medium", "high", "xhigh", "max").map(::effortLabel))
        assertEquals(listOf("Min", "Low", "Med", "High", "XHigh", "Max"), listOf("minimal", "low", "medium", "high", "xhigh", "max").map(::effortMark))
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
    }

    // The model control's mark: the word that sets a model apart, its version only where another reads the same; and
    // its maker, whose logo it shows.
    @Test fun modelMarks() {
        assertEquals("Carbon", modelTag("gemini-4-carbon"))
        assertEquals("Carbon", modelTag("Gemini 4 Carbon"))
        assertEquals("Opus", modelTag("Opus 5.5", listOf("Opus 5.5", "Sonnet 5.5")))
        assertEquals("Opus 5.5", modelTag("Opus 5.5", listOf("Opus 5.5", "Opus 4.1")))
        assertEquals("Flash", modelTag("DeepSeek-V4.1-Flash"))
        assertEquals("Pro", modelTag("[\"deepseek\",\"deepseek-v4-pro\"]"))
        assertEquals("Sonnet", modelTag("Sonnet 5.5 (1M)"))
        assertEquals("Astra", modelTag("gpt-6-astra"))
        assertEquals("", modelTag(""))
        assertEquals("gemini", modelMaker("gemini-4-carbon Gemini 4 Carbon"))
        assertEquals("claude", modelMaker("opus claude-opus-5-5 Opus 5.5"))
        assertEquals("claude", modelMaker("Sonnet 5.5"))
        assertEquals("codex", modelMaker("gpt-6-astra"))
        assertEquals("codex", modelMaker("o3"))
        assertEquals("deepseek", modelMaker("[\"deepseek\",\"deepseek-v4-pro\"]"))
        assertEquals("kimi", modelMaker("kimi-k2"))
        assertNull(modelMaker("magpie/group/v4.1"))
    }

    // The catalogs as the machine sends them (protojson: 64-bit times as strings).
    @Test fun catalogsAreRead() {
        val a = ConnectClient.json.decodeFromString(
            AgentStatus.serializer(),
            """{"name":"antigravity","available":true,"own":{},"modelCatalogs":[{"scope":"aide","source":"acp_session","state":"known","models":[{"id":"gemini-4-carbon","efforts":["low","medium","high"]}],"defaultModel":"gemini-4-carbon","currentModel":"gemini-4-carbon","observedAtUnixMs":"1764500000000","expiresAtUnixMs":"1764503600000"}]}""",
        )
        assertEquals(1764500000000L, a.modelCatalogs.single().observedAtUnixMs)
        assertEquals(listOf("low", "medium", "high"), modelEfforts(withCatalogModels(a)))
        assertEquals("gemini-4-carbon", withCatalogModels(a)!!.own?.model)
    }
}
