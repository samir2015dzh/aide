package io.aide.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.ApiError
import io.aide.android.api.OpenWakeLinkResponse
import io.aide.android.api.SetWakeRequest
import io.aide.android.api.WakeCheck
import io.aide.android.api.checkWake
import io.aide.android.api.openWakeLink
import io.aide.android.api.setWake
import io.aide.android.model.AppModel
import io.aide.android.model.bearer
import io.aide.android.model.hostOf
import io.aide.android.model.humanError
import io.aide.android.model.wakeProblemText
import io.aide.android.model.wakeReason
import io.aide.android.model.wakeStateText
import io.aide.android.model.wakeUrlProblem
import io.aide.android.model.wakeWho
import kotlinx.coroutines.launch

// An agent's doorbell, approved on the phone (工单 #228), as the desktop's Wake sheet: opened from its link
// (aide://wake?code=…), its notification or Needs You. What the agent gave shows as given, its key only masked with
// a fingerprint, and what can't work is said as it opens; one tap approves it, and Aide's relay rings it once to try,
// the way it will ring for messages. Without a webhook given, its URL and key are typed, checked as typed.

private enum class WakeStage { Loading, Approve, Manual, Checking, Done }

@Composable
fun WakeSheet(model: AppModel, open: AppModel.WakeOpen) {
    val world by model.world.collectAsState()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var req by remember(open) { mutableStateOf<OpenWakeLinkResponse?>(null) }
    var stage by remember(open) { mutableStateOf(WakeStage.Loading) }
    var given by remember(open) { mutableStateOf(false) }
    var error by remember(open) { mutableStateOf<String?>(null) }
    var url by remember(open) { mutableStateOf("") }
    var key by remember(open) { mutableStateOf("") }
    var check by remember(open) { mutableStateOf<WakeCheck?>(null) }
    var saved by remember(open) { mutableStateOf(false) }
    var secret by remember(open) { mutableStateOf("") }
    // The signing secret shows only once (工单 #288): closing before it is copied asks first.
    var copied by remember(open) { mutableStateOf(false) }
    var leaving by remember(open) { mutableStateOf(false) }
    LaunchedEffect(open) {
        val api = model.api ?: return@LaunchedEffect
        try {
            val o = api.openWakeLink(open.code, open.requestId)
            req = o
            given = o.url.isNotEmpty()
            stage = if (given) WakeStage.Approve else WakeStage.Manual
        } catch (e: ApiError) {
            error = humanError(e)
            stage = WakeStage.Done
        }
    }
    fun save(keep: Boolean, asGiven: Boolean) {
        val api = model.api ?: return
        given = asGiven
        stage = WakeStage.Checking
        check = null
        error = null
        secret = ""
        scope.launch {
            try {
                // When the owner replaced the agent's URL with another endpoint, omit code/requestId
                // so no older relay can forward the agent's sealed credentials to the new URL.
                val cur = req
                val replacedUrl = !asGiven && !cur?.url.isNullOrEmpty() && url.trim() != cur?.url
                val body = if (replacedUrl && !cur?.clientId.isNullOrEmpty()) {
                    SetWakeRequest(clientId = cur!!.clientId, name = cur.name, url = url.trim(), authorization = bearer(key), keep = keep)
                } else {
                    SetWakeRequest(code = open.code, requestId = open.requestId, url = if (asGiven) "" else url.trim(), authorization = if (asGiven) "" else bearer(key), keep = keep)
                }
                val res = api.setWake(body)
                check = res.check
                saved = res.wake != null
                secret = res.signingSecret
            } catch (e: ApiError) {
                error = humanError(e)
            }
            stage = WakeStage.Done
        }
    }
    val r = req
    val who = r?.let { wakeWho(world.clients, it.clientId, it.name) }.orEmpty()
    val title = when (stage) {
        WakeStage.Approve -> t("Approve ${r?.name?.ifEmpty { null } ?: who}’s doorbell", "批准 ${r?.name?.ifEmpty { null } ?: who} 的门铃")
        else -> t("Wake ${who.ifEmpty { "it" }}", "叫醒 ${who.ifEmpty { "它" }}")
    }
    val unkept = stage == WakeStage.Done && saved && secret.isNotEmpty() && !copied
    val copySecret = {
        copySensitive(context, "Signing secret", secret)
        copied = true
        model.say(t("Copied the signing secret", "已复制签名密钥"))
    }
    if (leaving) {
        IosAlert(
            onDismissRequest = { leaving = false },
            title = t("Copy the signing secret first?", "先复制签名密钥？"),
            actions = listOf(
                AlertAction(t("Keep it open", "继续查看"), AlertRole.Cancel) { leaving = false },
                AlertAction(t("Close without copying", "不复制，关闭"), AlertRole.Destructive) { leaving = false; model.closeWake() },
                AlertAction(t("Copy and close", "复制并关闭"), AlertRole.Preferred) { copySecret(); leaving = false; model.closeWake() },
            ),
        ) {
            Text(t("It shows only this once: once closed, Aide can't show it again.", "它只显示这一次，关掉后 Aide 无法再显示。"))
        }
    }
    IosSheet(onDismissRequest = { model.closeWake() }, title = title, holdOpen = unkept, onHeld = { leaving = true }) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            when (stage) {
                WakeStage.Loading -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    ActivityIndicator()
                    Text(t("Reading the request…", "正在读取请求…"), color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                WakeStage.Approve -> if (r != null) {
                    Text(
                        t("$who asks Aide to call this endpoint when messages wait for it. Check the address and the key’s fingerprint; once you approve, Aide’s relay rings it once to try, the way it will ring for messages.",
                            "$who 请 Aide 在有消息等它时调用下面这个端点。核对地址和密钥指纹，没问题就批准；批准后由 Aide 的中继先试叫一次，和以后有消息时走同一条路。"),
                        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Fact(t("Webhook", "Webhook"), r.url, mono = true)
                    Fact(t("Key", "密钥"), r.authorizationHint.ifEmpty { t("(none)", "（不带密钥）") }, mono = true)
                    if (r.signingSecretHint.isNotEmpty()) Fact(t("Signing secret (its own)", "签名密钥（它自己的）"), r.signingSecretHint, mono = true)
                    if (r.authorizationHint.isNotEmpty()) {
                        Text(t("Only its first and last characters and a fingerprint show: the whole key never appears here.", "这里只显示密钥的首尾几位和指纹，密钥全文不会出现。"),
                            style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    if (r.problems.isNotEmpty()) {
                        Column(Modifier.semantics { liveRegion = LiveRegionMode.Polite }, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(t("This request can’t work as it is:", "这个请求现在还用不了："), color = aide.redText, fontWeight = FontWeight.SemiBold)
                            r.problems.forEach { Text("· " + wakeProblemText(it), color = aide.redText, style = MaterialTheme.typography.bodyMedium) }
                            Text(t("Ask $who to put it right and ask again, or enter it yourself.", "请让 $who 改好后重新发起，或改为手动填写。"),
                                color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
                        }
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        PlainButton(onClick = { given = false; stage = WakeStage.Manual }) { Text(t("Enter it myself…", "改为手动填写…")) }
                        Spacer(Modifier.weight(1f))
                        FilledButton(onClick = { save(keep = false, asGiven = true) }, enabled = r.problems.isEmpty()) { Text(t("Approve and try once", "批准并试叫一次")) }
                    }
                }
                WakeStage.Manual -> {
                    Text(t("Paste the webhook’s address and key. The key is kept only in Aide: the bot never sees it.", "把 webhook 的地址和密钥贴过来。密钥只存在 Aide 里，bot 看不到。"),
                        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    val typed = wakeUrlProblem(url)
                    IosField(url, { url = it }, Modifier.fillMaxWidth(), label = t("Address (POST to)", "地址（POST to）"), placeholder = "https://…",
                        supportingText = typed?.let { p -> { Text(wakeProblemText(p), color = aide.redText) } })
                    IosField(key, { key = it }, Modifier.fillMaxWidth(), label = t("Key", "密钥（key）"), password = true)
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (r?.url?.isNotEmpty() == true) PlainButton(onClick = { given = true; stage = WakeStage.Approve }) { Text(t("Back", "返回")) }
                        Spacer(Modifier.weight(1f))
                        FilledButton(onClick = { save(keep = false, asGiven = false) }, enabled = url.isNotBlank() && typed == null) { Text(t("Try waking it", "叫醒一次试试")) }
                    }
                }
                WakeStage.Checking -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    ActivityIndicator()
                    Text(t("Aide’s relay is ringing it once, the way it will for messages…", "Aide 的中继正在叫醒它一次，和以后有消息时走同一条路…"), color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                WakeStage.Done -> {
                    val c = check
                    val ok = c?.ok == true
                    val activeUrl = if (given) r?.url.orEmpty() else url.trim()
                    Column(Modifier.semantics { liveRegion = LiveRegionMode.Polite }, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(
                            when {
                                ok -> t("Set up", "设置好了")
                                saved -> t("Saved, marked not working", "已保存，标记为不能用")
                                c != null -> t("It didn’t wake", "没叫醒")
                                else -> t("Couldn’t set it up", "没设置成")
                            },
                            style = IosType.Headline, color = if (ok) MaterialTheme.colorScheme.onSurface else aide.redText,
                        )
                        Text(
                            when {
                                ok -> t("It was woken once just now. From now on, Aide wakes it this way when messages arrive.", "刚才叫醒了一次。以后有新消息，Aide 都会这样叫醒它。")
                                c != null -> wakeReason(c.status, c.reason, c.step, c.target)
                                else -> error.orEmpty()
                            },
                            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (saved && secret.isNotEmpty() && !hostOf(activeUrl).endsWith("cursor.sh")) {
                        Column(Modifier.fillMaxWidth().aideInset().padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Fact(t("Signing secret (shown once)", "签名密钥（仅显示这一次）"), secret, mono = true)
                            PlainButton(contentPadding = PaddingValues(vertical = 4.dp), onClick = { copySecret() }) {
                                Text(if (copied) t("Copied · copy again", "已复制 · 再复制一次") else t("Copy signing secret", "复制签名密钥"))
                            }
                        }
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (!ok && !saved && c != null) PlainButton(onClick = { save(keep = true, asGiven = given) }) { Text(t("Save anyway", "仍然保存")) }
                        Spacer(Modifier.weight(1f))
                        if (ok || saved || r == null) FilledButton(onClick = { if (unkept) leaving = true else model.closeWake() }) { Text(t("Done", "完成")) }
                        else FilledButton(onClick = { stage = if (given) WakeStage.Approve else WakeStage.Manual }) { Text(t("Go back", "返回修改")) }
                    }
                }
            }
        }
    }
}

@Composable
private fun Fact(label: String, value: String, mono: Boolean = false) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(label, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value, style = MaterialTheme.typography.bodyMedium, fontFamily = if (mono) FontFamily.Monospace else null)
    }
}

/**
 * Doorbells waiting on the owner, as Needs You's first cards (工单 #228, #229): one an agent asked for, opened to be
 * approved; one that doesn't get through, said where the relay's ring stopped, tried again from here.
 */
@Composable
fun DoorbellAlerts(model: AppModel) {
    val d by model.doorbells.collectAsState()
    val world by model.world.collectAsState()
    val scope = rememberCoroutineScope()
    var trying by remember { mutableStateOf<Set<String>>(emptySet()) }
    if (d.count == 0) return
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        d.requests.forEach { r ->
            val who = wakeWho(world.clients, r.clientId, r.name)
            DoorbellCard(
                title = t("$who asks for a doorbell", "$who 请求设置门铃"),
                detail = r.problems.firstOrNull()?.let(::wakeProblemText)
                    ?: if (r.url.isNotEmpty()) listOf(r.url, r.authorizationHint).filter { it.isNotEmpty() }.joinToString(" · ")
                    else t("Its webhook’s URL and key are yours to enter", "需要你填入它的 webhook 地址和密钥"),
                bad = false,
                action = if (r.url.isNotEmpty()) t("Check and approve", "核对并批准") else t("Set up", "去设置"),
                busy = false,
            ) { model.openWake(requestId = r.requestId) }
        }
        d.unwell.forEach { w ->
            val who = wakeWho(world.clients, w.clientId, w.name)
            val id = "${w.clientId}/${w.name}"
            DoorbellCard(
                title = if (w.state == "broken") t("$who’s doorbell stopped", "$who 的门铃已停用")
                else t("$who’s doorbell isn’t getting through (${w.failures} in a row)", "$who 的门铃叫不醒它（连续 ${w.failures} 次）"),
                detail = "${wakeStateText(w.state)} · " + wakeReason(w.lastStatus, w.reason, w.step, hostOf(w.url)),
                bad = w.state == "broken",
                action = t("Try again", "再试一次"),
                busy = id in trying,
            ) {
                if (id in trying) return@DoorbellCard
                val api = model.api ?: return@DoorbellCard
                trying = trying + id
                scope.launch {
                    try {
                        val res = api.checkWake(w.clientId, w.name)
                        model.say(if (res.check?.ok == true) t("It got through.", "叫醒了。") else res.check?.let { wakeReason(it.status, it.reason, it.step, it.target) } ?: "")
                    } catch (e: ApiError) {
                        model.say(humanError(e))
                    }
                    trying = trying - id
                    model.refreshDoorbells()
                }
            }
        }
    }
}

@Composable
internal fun DoorbellCard(title: String, detail: String, bad: Boolean, action: String, busy: Boolean, lines: Int = 3, onClick: () -> Unit) {
    val shape = RoundedCornerShape(Radius.Lg)
    val tint = if (bad) aide.red else aide.orange
    Row(
        Modifier.fillMaxWidth().height(IntrinsicSize.Min).aideCard(shape).border(1.dp, tint.copy(alpha = 0.35f), shape).rowPress(onClick = { if (!busy) onClick() }),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(3.dp).fillMaxHeight().heightIn(min = 64.dp).background(tint))
        Column(Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(title, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis)
            Text(detail, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = lines, overflow = TextOverflow.Ellipsis)
        }
        TintedButton(onClick = onClick, enabled = !busy, contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp), modifier = Modifier.padding(end = 12.dp)) {
            Text(if (busy) t("Trying…", "正在试…") else action)
        }
    }
}
