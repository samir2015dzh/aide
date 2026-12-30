package io.aide.android

import io.aide.android.api.AgentMode
import io.aide.android.api.AgentModel
import io.aide.android.api.AgentStatus
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Persona
import io.aide.android.api.Project
import io.aide.android.model.World
import io.aide.android.model.personaChoices
import io.aide.android.model.personaReady
import io.aide.android.api.ConnectClient
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Contacts (docs/personas.md): what the phone sends and works out of them. */
class PersonasTest {
    private val world = World(
        machines = listOf(Machine("m_1", "mac", status = MachineStatus(agents = listOf(
            AgentStatus("deepseek", available = true, models = listOf(AgentModel("pro", efforts = listOf("low", "high")), AgentModel("flash", efforts = listOf("max"))), modes = listOf(AgentMode("ask"), AgentMode("code"))),
            AgentStatus("codex", available = false),
        )))),
        projects = listOf(Project("m_1", "demo"), Project("m_1", "claude-only", agents = listOf("claude")), Project("m_2", "far")),
    )

    @Test fun choicesAreTheMachinesForTheAgentPicked() {
        val c = personaChoices(world, Persona(machineId = "m_1", agent = "deepseek"))
        assertEquals(listOf("deepseek"), c.agents.map { it.name }) // codex is not available there
        assertEquals(listOf("demo"), c.projects.map { it.projectId })
        assertEquals(listOf("low", "high", "max"), c.efforts)
        assertEquals(listOf("max"), personaChoices(world, Persona(machineId = "m_1", agent = "deepseek", model = "flash")).efforts)
        // One kept with an agent no longer available still shows it.
        assertEquals(listOf("deepseek", "codex"), personaChoices(world, Persona(machineId = "m_1", agent = "codex")).agents.map { it.name })
        assertNull(personaChoices(world, Persona(machineId = "m_9", agent = "deepseek")).agent)
    }

    @Test fun readiness() {
        assertFalse(personaReady(Persona(name = " ", machineId = "m_1", agent = "a", projectId = "p")))
        assertTrue(personaReady(Persona(name = "A", machineId = "m_1", agent = "a", projectId = "p")))
    }

    @Test fun savingSendsTheContactAndReadsItAsKept() = runBlocking {
        val server = MockWebServer()
        server.start()
        try {
            server.enqueue(MockResponse().setBody("""{"persona":{"personaId":"p_2","name":"B","icon":"owl","machineId":"m_1","projectId":"demo","agent":"deepseek","mode":"code"}}"""))
            val kept = LocalApi(server.port.toLong(), "tok").savePersona(Persona(name = "B", icon = "owl", machineId = "m_1", projectId = "demo", agent = "deepseek", mode = "code"))
            assertEquals("p_2", kept!!.personaId)
            val sent = ConnectClient.json.parseToJsonElement(server.takeRequest().body.readUtf8()).jsonObject["persona"]!!.jsonObject
            assertEquals("code", sent["mode"]!!.jsonPrimitive.content)
            assertNull(sent["sessionId"]) // defaults left out
        } finally {
            server.shutdown()
        }
    }
}
