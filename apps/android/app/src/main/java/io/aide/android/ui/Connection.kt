package io.aide.android.ui

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.aide.android.connection.Link
import io.aide.android.model.AppModel

fun linkText(l: Link): String = when (l) {
    Link.Connected -> t("connected", "已连接")
    Link.Reconnecting -> t("reconnecting…", "重连中…")
    Link.Disconnected -> t("disconnected", "已断开")
}

/** This phone's app settings, where HyperOS keeps Battery saver and Autostart. */
fun openAppSettings(context: Context) {
    runCatching {
        context.startActivity(
            Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }
}

/** Whether Aide's notifications show: Android 13 and later ask the person first, and any version lets them be turned off. */
fun notificationsAllowed(context: Context): Boolean = NotificationManagerCompat.from(context).areNotificationsEnabled()

/** This phone's notification settings for Aide, where they are turned back on once Android no longer asks. */
fun openNotificationSettings(context: Context) {
    runCatching {
        context.startActivity(
            Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }.onFailure { openAppSettings(context) }
}

/**
 * Whether Android refused the leave to notify without asking (工单 #297 #44): refused once more after it would no longer
 * say why (it was refused for good before), so nothing showed; refused right after the person said no in Android's own
 * question is theirs, and left as it is.
 */
fun refusedUnasked(granted: Boolean, rationaleBefore: Boolean, rationaleAfter: Boolean): Boolean = !granted && !rationaleBefore && !rationaleAfter

/**
 * Asking for the leave to notify (工单 #288: when it is needed, not at first launch): Android's own question where it
 * can ask, otherwise this phone's notification settings. [done] hears whether notifications show. A refusal is left as
 * it is: Settings › This phone shows notifications off, and its row opens the settings. Refused for good, so that
 * Android no longer asks, this phone's notification settings open instead (工单 #297 #44).
 */
@Composable
fun rememberNotificationAsk(done: (Boolean) -> Unit = {}): () -> Unit {
    val context = LocalContext.current
    val latest by rememberUpdatedState(done)
    val rationaleBefore = remember { java.util.concurrent.atomic.AtomicBoolean(false) }
    val rationale = { context.findActivity()?.let { ActivityCompat.shouldShowRequestPermissionRationale(it, Manifest.permission.POST_NOTIFICATIONS) } == true }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (refusedUnasked(granted, rationaleBefore.get(), rationale())) openNotificationSettings(context)
        latest(granted && notificationsAllowed(context))
    }
    return remember(launcher, context) {
        {
            when {
                notificationsAllowed(context) -> latest(true)
                Build.VERSION.SDK_INT >= 33 &&
                    ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED -> {
                    rationaleBefore.set(rationale())
                    launcher.launch(Manifest.permission.POST_NOTIFICATIONS)
                }
                else -> openNotificationSettings(context)
            }
        }
    }
}

/** The switch for staying connected in the background and the way to HyperOS's settings (Settings › This phone); the connection's state is its card's pill. */
@Composable
fun KeepaliveSettings(model: AppModel) {
    val on by model.keepalive.enabled.collectAsState()
    val context = LocalContext.current
    var allowed by remember { mutableStateOf(notificationsAllowed(context)) }
    // Turned on or off in Android's settings while Aide was away: read again on coming back.
    LifecycleResumeEffect(Unit) {
        allowed = notificationsAllowed(context)
        onPauseOrDispose {}
    }
    val ask = rememberNotificationAsk { allowed = it }
    // Staying connected is for notifying: turning it on asks for the leave to, said as the switch's reason.
    val flip: (Boolean) -> Unit = { v ->
        model.keepalive.enable(v)
        if (v && !notificationsAllowed(context)) ask()
    }
    // Rows of Settings › This phone's card (its leading padding is the hairlines' inset).
    Hairline()
    val press = remember { MutableInteractionSource() }
    Row(Modifier.fillMaxWidth().switchRow(on, interaction = press) { flip(it) }.padding(end = 16.dp, top = 11.dp, bottom = 11.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(t("Stay connected in the background", "后台保持连接"), style = MaterialTheme.typography.bodyLarge)
            Text(
                if (on) {
                    t("Notifies you while Aide is in the background, with a quiet notification that it is connected.", "Aide 在后台时也能通知你，并显示一条安静的「已连接」常驻通知。")
                } else {
                    t("Notifies you only while Aide is open.", "仅在 Aide 打开时通知你。")
                },
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Spacer(Modifier.width(12.dp))
        IosSwitch(checked = on, onCheckedChange = null, interaction = press)
    }
    Hairline()
    Row(
        Modifier.fillMaxWidth().then(if (allowed) Modifier else Modifier.rowPress { openNotificationSettings(context) }).padding(end = 16.dp, top = 11.dp, bottom = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(t("Notifications", "通知"), style = MaterialTheme.typography.bodyLarge)
            if (!allowed) {
                Text(
                    t("Off: what needs you won't pop up. Tap to turn them on.", "已关闭：需要你处理的事不会弹出提醒。点这里开启。"),
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        Spacer(Modifier.width(12.dp))
        if (allowed) StatusPill(t("On", "已开启"), Tone.Good) else StatusPill(t("Off", "已关闭"), Tone.Warn)
    }
    if (on) {
        Hairline()
        Text(t("Battery and autostart settings", "省电策略与自启动设置"), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.fillMaxWidth().rowPress { openAppSettings(context) }.padding(end = 16.dp, top = 11.dp, bottom = 11.dp))
    }
}

/**
 * Once, while staying connected is on: how to keep HyperOS from ending
 * the connection (Battery saver: No restrictions; Autostart on). Skipped
 * or followed, it is not shown again.
 */
@Composable
fun BackgroundGuide(model: AppModel) {
    val on by model.keepalive.enabled.collectAsState()
    val guided by model.keepalive.guided.collectAsState()
    val asked by model.keepalive.notifyAsked.collectAsState()
    val context = LocalContext.current
    // One question at a time: the leave to notify first (NotificationAsk), then this guide.
    if (!on || guided || (!asked && !notificationsAllowed(context))) return
    IosAlert(
        onDismissRequest = { model.keepalive.guideDone() },
        title = t("Get notified in the background", "在后台也收到通知"),
        actions = listOf(
            AlertAction(t("Skip", "跳过"), AlertRole.Cancel) { model.keepalive.guideDone() },
            AlertAction(t("Open settings", "去设置"), AlertRole.Preferred) {
                model.keepalive.guideDone()
                openAppSettings(context)
            },
        ),
    ) {
        Text(
            t(
                "Aide keeps its own connection to notify you. So that HyperOS doesn’t end it in the background:",
                "Aide 靠自己的连接通知你。为免 HyperOS 在后台把它断掉，建议：",
            ),
        )
        Text(t("1. Battery saver: No restrictions", "1. 省电策略设为「无限制」"))
        Text(t("2. Autostart: on", "2. 打开「自启动」"))
        Text(
            t(
                "Both are in Settings › Apps › Manage apps › Aide (or long-press the Aide icon › App info).",
                "两项都在 设置 › 应用设置 › 应用管理 › Aide（或长按桌面上的 Aide 图标 › 应用信息）。",
            ),
            style = MaterialTheme.typography.bodySmall,
        )
        Text(
            t(
                "Even so, after Aide is swiped away from recent apps, notifications may not arrive.",
                "即使这样设置，从最近任务里划掉 Aide 后，通知仍可能收不到。",
            ),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/**
 * Once, after logging in (工单 #288; it used to be asked at first launch, before anything said why): what Aide's
 * notifications are for, then Android's own question. Later or refused, Settings › This phone shows it and asks again.
 */
@Composable
fun NotificationAsk(model: AppModel) {
    val asked by model.keepalive.notifyAsked.collectAsState()
    val context = LocalContext.current
    if (asked) return
    if (notificationsAllowed(context)) {
        androidx.compose.runtime.LaunchedEffect(Unit) { model.keepalive.notifyAskDone() }
        return
    }
    val ask = rememberNotificationAsk()
    IosAlert(
        onDismissRequest = { model.keepalive.notifyAskDone() },
        title = t("Let Aide notify you?", "让 Aide 给你发通知？"),
        actions = listOf(
            AlertAction(t("Not now", "以后再说"), AlertRole.Cancel) { model.keepalive.notifyAskDone() },
            AlertAction(t("Continue", "继续"), AlertRole.Preferred) {
                model.keepalive.notifyAskDone()
                ask()
            },
        ),
    ) {
        Text(
            t(
                "When a session waits for you or an agent asks for your approval, Aide tells you, even with the app closed.",
                "会话在等你、或 Agent 需要你批准时，Aide 会提醒你，App 没打开也能收到。",
            ),
        )
        Text(t("You can change this in Settings › This phone.", "之后可以在「设置 › 这台手机」里改。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}
