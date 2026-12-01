package io.aide.android

import io.aide.android.api.Client
import io.aide.android.api.Wake
import io.aide.android.api.WakeProblem
import io.aide.android.api.WakeRequest
import io.aide.android.model.Doorbells
import io.aide.android.model.bearer
import io.aide.android.model.hostOf
import io.aide.android.model.wakeProblemText
import io.aide.android.model.wakeReason
import io.aide.android.model.wakeUrlProblem
import io.aide.android.model.wakeWho
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.util.Locale

/** 工单 #228, #229: doorbells waiting on the owner, said in the owner's words, as the desktop says them. */
class DoorbellsTest {
    @Before fun zh() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    @Test fun whatWaitsOnTheOwner() {
        val d = Doorbells(
            requests = listOf(WakeRequest(requestId = "r1", clientId = "c_hermes")),
            wakes = listOf(Wake(clientId = "c_a", state = "on"), Wake(clientId = "c_b", state = "failing"), Wake(clientId = "c_c", state = "broken")),
        )
        assertEquals(listOf("c_b", "c_c"), d.unwell.map { it.clientId })
        assertEquals(3, d.count)
    }

    @Test fun whereTheRelaysRingStopped() {
        val r = wakeReason(0, "Aide's relay ...", "address", "10.0.0.5")
        assertTrue(r, r.contains("中继") && r.contains("10.0.0.5") && r.contains("100.64.0.0/10"))
        assertTrue(wakeReason(0, "x", "dns", "agent-host.example.ts.net").contains("agent-host.example.ts.net"))
        assertTrue(wakeReason(0, "x", "tls", "h").contains("证书"))
        assertEquals("对方回复 401：密钥不对", wakeReason(401, "", "http", "h"))
        assertEquals("Aide 的中继连不上这个 webhook", wakeReason(0, "something", "", ""))
    }

    @Test fun problemsAsTyped() {
        assertNull(wakeUrlProblem(""))
        assertNull(wakeUrlProblem("https://agent-host.example.ts.net/aide/doorbell"))
        assertEquals("not_https", wakeUrlProblem("http://agent-host.example.ts.net/aide/doorbell")?.code)
        assertEquals("invalid", wakeUrlProblem("agent-host.example.ts.net/aide")?.code)
        assertEquals("credentials_in_url", wakeUrlProblem("https://user:pw@example.com/hook")?.code)
        assertNull(wakeUrlProblem("http://127.0.0.1:8080/hook")) // the relay's to judge
        assertEquals("地址必须以 https:// 开头（Aide 只通过 TLS 叫醒）", wakeProblemText(WakeProblem("url", "not_https")))
        // One this app has no words for: which part to check, never the relay's English (工单 #235).
        assertEquals("请检查 webhook 地址", wakeProblemText(WakeProblem("url", "new_kind", "as the relay said")))
    }

    @Test fun namesAndKeys() {
        val clients = listOf(Client(clientId = "c_hermes", label = "Hermes (agent-host)"))
        assertEquals("Hermes", wakeWho(clients, "c_hermes", ""))
        assertEquals("Hermes · ops", wakeWho(clients, "c_hermes", "ops"))
        assertEquals("c_other", wakeWho(clients, "c_other", ""))
        assertEquals("Bearer crsr_x", bearer("crsr_x"))
        assertEquals("Bearer crsr_x", bearer("Bearer crsr_x"))
        assertEquals("agent-host.example.ts.net", hostOf("https://agent-host.example.ts.net/aide/doorbell"))
    }
}
