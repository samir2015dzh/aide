package io.aide.android.ui

import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.background
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import io.aide.android.model.AndroidRelease
import io.aide.android.model.AppUpdate
import io.aide.android.update.Updater

/** Settings for "Install unknown apps", at Aide's own switch. */
private fun openInstallSettings(context: Context) {
    runCatching {
        context.startActivity(
            Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${context.packageName}")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }
}

/**
 * The version row of Settings › This phone, with Check for Updates beside it, and under it what came of the check:
 * up to date, a new version (its release notes, Download and Install), the download's progress, or why it failed.
 */
@Composable
fun VersionRows(updates: Updater) {
    val u by updates.state.collectAsState()
    val context = LocalContext.current
    val uri = LocalUriHandler.current
    // Download and Install pressed while Android doesn't let Aide install apps: what to allow, and where.
    var allowing by remember { mutableStateOf(false) }
    fun start(r: AndroidRelease) {
        if (updates.mayInstall()) updates.downloadAndInstall(r) else allowing = true
    }
    Hairline()
    Row(Modifier.fillMaxWidth().padding(end = 6.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(t("Version", "版本"), style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
        Text(updates.current, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        if (u != AppUpdate.Off) {
            val idle = u == AppUpdate.Idle || u == AppUpdate.Current || u is AppUpdate.Failed
            PlainButton(onClick = { updates.check() }, enabled = idle) { Text(t("Check for Updates", "检查更新")) }
        } else {
            HSpace(10)
        }
    }
    val line = updateLine(u)
    if (line.isNotEmpty()) Column(Modifier.fillMaxWidth().padding(end = 16.dp, bottom = 11.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        val failed = u as? AppUpdate.Failed
        Text(line, style = MaterialTheme.typography.bodySmall, color = if (failed != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
        // The download's progress as a bar, with a way to stop it (工单 #288).
        (u as? AppUpdate.Downloading)?.let { d ->
            val fraction = if (d.release.size > 0) (d.done.toFloat() / d.release.size).coerceIn(0f, 1f) else 0f
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier.weight(1f).height(4.dp).clip(CircleShape).background(aide.fill)
                        .semantics { progressBarRangeInfo = ProgressBarRangeInfo(fraction, 0f..1f) },
                ) {
                    Box(Modifier.fillMaxWidth(fraction).fillMaxHeight().background(aide.accent))
                }
                PlainButton(onClick = { updates.cancelDownload() }) { Text(t("Cancel", "取消")) }
            }
        }
        failed?.message?.takeIf { it.isNotEmpty() }?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 3)
        }
        val release = when (val s = u) {
            is AppUpdate.Available -> s.release
            is AppUpdate.Failed -> s.release
            is AppUpdate.Ready -> s.release
            is AppUpdate.Installing -> s.release
            else -> null
        }
        if (release != null) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                when (u) {
                    is AppUpdate.Ready -> FilledButton(onClick = { if (updates.mayInstall()) updates.install() else allowing = true }) { Text(t("Install", "安装")) }
                    // Android's confirmation may not have shown (the app was behind) or been left unanswered (工单 #192).
                    is AppUpdate.Installing -> FilledButton(onClick = { if (updates.mayInstall()) updates.install() else allowing = true }) { Text(t("Install Again", "重新安装")) }
                    is AppUpdate.Failed -> FilledButton(onClick = { start(release) }) { Text(t("Try Again", "重试")) }
                    else -> FilledButton(onClick = { start(release) }) { Text(t("Download and Install", "下载并安装")) }
                }
                PlainButton(onClick = { runCatching { uri.openUri(release.notesUrl) } }, contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp)) {
                    Text(t("Release Notes", "更新说明"))
                }
            }
        }
    }
    if (allowing) {
        IosAlert(
            onDismissRequest = { allowing = false },
            title = t("Let Aide install its updates", "允许 Aide 安装更新"),
            message = t(
                "Android installs apps only from apps you allow. In the settings that open, turn on “Allow from this source” for Aide, come back and try again. Android still asks you to confirm each install.",
                "Android 只允许你授权过的应用安装应用。请在打开的设置里为 Aide 打开「允许来自此来源的应用」，返回后再试一次。每次安装 Android 仍会请你确认。",
            ),
            actions = listOf(
                AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { allowing = false },
                AlertAction(t("Open Settings", "去设置"), AlertRole.Preferred) {
                    allowing = false
                    openInstallSettings(context)
                },
            ),
        )
    }
}
