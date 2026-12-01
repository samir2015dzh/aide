package io.aide.android.model

import io.aide.android.api.Client
import io.aide.android.api.Wake
import io.aide.android.api.WakeProblem
import io.aide.android.api.WakeRequest
import io.aide.android.ui.t
import java.net.URI

// Doorbells waiting on the owner (工单 #228, #229), as the desktop's doorbells.ts: those the owner's agents asked for,
// and those that don't get through; said in the owner's words.

data class Doorbells(val requests: List<WakeRequest> = emptyList(), val wakes: List<Wake> = emptyList()) {
    /** Doorbells that don't get through: broken (they stopped ringing) or failing (they ring, but nothing takes it). */
    val unwell get() = wakes.filter { isUnwell(it) }
    /** What waits on the owner here: each a row of Needs You. */
    val count get() = requests.size + unwell.size
}

fun isUnwell(w: Wake): Boolean = w.state == "broken" || w.state == "failing"

/** A doorbell's state in a word. */
fun wakeStateText(state: String): String = when (state) {
    "on" -> t("On", "已开")
    "failing" -> t("Not getting through", "失效中")
    else -> t("Not working", "不能用")
}

/**
 * Why a ring didn't get through: where Aide's relay stopped (工单 #228, #229: the relay rings it, as it will for
 * messages), or how the webhook answered; else the reason Aide gave.
 */
fun wakeReason(status: Int, reason: String, step: String = "", target: String = ""): String = when (step) {
    "dns" -> t("Aide’s relay can’t find $target: the name doesn’t resolve from the relay", "Aide 的中继找不到 $target：从中继那边解析不了这个域名")
    "address" -> t("Aide’s relay won’t ring $target: it is neither a public address nor on a tailnet (100.64.0.0/10)", "Aide 的中继不叫 $target：它既不是公网地址，也不在 tailnet（100.64.0.0/10）里")
    "connect" -> t("Aide’s relay can’t connect to $target: nothing took the connection", "Aide 的中继连不上 $target：对方没有接受连接")
    "timeout" -> t("Aide’s relay got no answer from $target in time: can the relay reach it?", "Aide 的中继等 $target 回应超时：从中继那边访问得到它吗？")
    "tls" -> t("Aide’s relay reached $target but can’t trust its certificate", "Aide 的中继连上了 $target，但不信任它的证书")
    "redirect" -> t("$target answered with a redirect, which Aide’s relay doesn’t follow: enter the address it redirects to", "$target 回了一个跳转，中继不跟随跳转：请填跳转后的地址")
    else -> when {
        status == 400 -> t("It answered 400: is the routine turned on?", "对方回复 400：定时任务暂停了吗？")
        status == 401 || status == 403 -> t("It answered $status: the key is wrong", "对方回复 $status：密钥不对")
        status == 404 || status == 410 -> t("It answered $status: no such webhook, check the address", "对方回复 $status：没有这个 webhook，检查一下地址")
        status == 429 -> t("It is busy (429): try again in a while", "对方正忙（429）：过一会儿再试")
        status >= 500 -> t("It failed ($status): try again in a while", "对方出错了（$status）：过一会儿再试")
        // Any other answer, or none, or a step this app has no words for: in words, never the relay's English (工单 #235).
        status > 0 -> t("It answered $status and didn’t take the ring: check the address and how it is set up", "对方回复 $status，没接下这次叫醒：检查一下地址和它那边的设置")
        reason.isNotEmpty() || step.isNotEmpty() -> t("Aide’s relay can’t reach this webhook", "Aide 的中继连不上这个 webhook")
        else -> ""
    }
}

/** What is wrong with a request's webhook or key, in the owner's words. */
fun wakeProblemText(p: WakeProblem): String = when ("${p.field}.${p.code}") {
    "url.invalid" -> t("The address isn’t a whole URL: enter it in full, starting https://", "地址不完整：请填以 https:// 开头的完整网址")
    "url.not_https" -> t("The address must start https:// (Aide rings webhooks only over TLS)", "地址必须以 https:// 开头（Aide 只通过 TLS 叫醒）")
    "url.private_address" -> t("Aide’s relay can’t reach this address: it is neither public nor on a tailnet (100.64.0.0/10)", "Aide 的中继访问不到这个地址：它既不是公网地址，也不在 tailnet（100.64.0.0/10）里")
    "url.credentials_in_url" -> t("The address carries a user name or password: put the key in Authorization instead", "地址里带了用户名或密码：请把密钥放在 Authorization 里，不要写进网址")
    "signing_secret.invalid" -> t("The signing secret isn’t a Standard Webhooks secret: give it as whsec_ and its base64", "签名密钥格式不对：应为 whsec_ 加 base64")
    "authorization.invalid" -> t("The key isn’t one line: give the Authorization value exactly as the endpoint expects it", "密钥不是一行：请原样给出端点要求的 Authorization 值")
    // One this app has no words for: which part to check, never the relay's English (工单 #235).
    else -> when (p.field) {
        "url" -> t("Check the webhook address", "请检查 webhook 地址")
        "signing_secret" -> t("Check the signing secret", "请检查签名密钥")
        "authorization" -> t("Check the key (Authorization)", "请检查密钥（Authorization）")
        else -> t("Check what was filled in", "请检查填写的内容")
    }
}

/**
 * What is wrong with a webhook URL as typed, before anything is sent (工单 #228: said as the field is filled). The
 * relay checks again, addresses too; http on this phone is the relay's to judge.
 */
fun wakeUrlProblem(raw: String): WakeProblem? {
    val s = raw.trim()
    if (s.isEmpty()) return null
    val u = runCatching { URI(s) }.getOrNull()
    if (u == null || u.host.isNullOrEmpty() || u.scheme.isNullOrEmpty()) return WakeProblem("url", "invalid")
    if (!u.userInfo.isNullOrEmpty()) return WakeProblem("url", "credentials_in_url")
    if (u.scheme != "https" && !(u.scheme == "http" && u.host in setOf("127.0.0.1", "localhost", "[::1]"))) return WakeProblem("url", "not_https")
    return null
}

/** A URL's host, which a failing ring names. */
fun hostOf(url: String): String = runCatching { URI(url).let { if (it.port > 0) "${it.host}:${it.port}" else it.host } }.getOrNull() ?: url

/** An agent as the owner knows it: its grant's label, without the place in brackets; its name under it, if any. */
fun wakeWho(clients: List<Client>, clientId: String, name: String): String {
    val agent = clients.firstOrNull { it.clientId == clientId }?.label?.substringBefore(" (")?.trim()?.ifEmpty { null } ?: clientId
    return if (name.isEmpty()) agent else "$agent · $name"
}

/** The Authorization header a typed key goes in: a routine's key is a bearer key. */
fun bearer(key: String): String {
    val k = key.trim()
    return if (k.isEmpty() || k.startsWith("bearer ", ignoreCase = true)) k else "Bearer $k"
}
