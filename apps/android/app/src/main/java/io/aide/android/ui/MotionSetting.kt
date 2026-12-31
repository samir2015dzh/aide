package io.aide.android.ui

import android.content.Context
import android.content.SharedPreferences
import android.database.ContentObserver
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.platform.compositionContext
import androidx.compose.ui.platform.createLifecycleAwareWindowRecomposer
import androidx.compose.ui.unit.dp

/**
 * Whether this phone's Aide moves (所有者 2026-12-30): one switch, on or off, kept on the phone. Never chosen, the
 * system's "remove animations" decides; chosen, the choice does, over the system's. This is the one place that decides:
 * whatever ends (a fade, a spring, a page sliding in) is timed by [scale], which the window's composition runs on, its
 * dialogs, sheets and menus with it, so off makes each arrive at once; what loops asks [reducedMotion].
 */
object MotionSetting {
    private var prefs: SharedPreferences? = null
    private var watching = false

    /** What the owner chose here; null while they never did. */
    var chosen by mutableStateOf<Boolean?>(null)
        private set

    /** The system's animator duration scale: 0 with its animations removed. */
    private var system by mutableFloatStateOf(1f)

    /** Whether anything moves. */
    val on: Boolean get() = chosen ?: (system > 0f)

    /** The system's speed while the app moves: a phone set to half or twice as fast stays so. */
    val scale = object : MotionDurationScale {
        override val scaleFactor: Float get() = if (!on) 0f else if (system > 0f) system else 1f
    }

    /** Read as the app starts, before its first frame; the system's setting is followed from then on. */
    fun load(context: Context) {
        val app = context.applicationContext
        prefs = app.getSharedPreferences("motion", Context.MODE_PRIVATE).also { chosen = if (it.contains(ON)) it.getBoolean(ON, true) else null }
        val read = { system = runCatching { Settings.Global.getFloat(app.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) }.getOrDefault(1f) }
        read()
        if (watching) return
        watching = true
        app.contentResolver.registerContentObserver(
            Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE), false,
            object : ContentObserver(null) { override fun onChange(selfChange: Boolean) = read() },
        )
    }

    fun choose(moves: Boolean) {
        prefs?.edit()?.putBoolean(ON, moves)?.apply()
        chosen = moves
    }

    private const val ON = "on"
}

/** The activity's content on a composition timed by [MotionSetting.scale]. */
fun ComponentActivity.setAideContent(content: @Composable () -> Unit) {
    window.decorView.compositionContext = window.decorView.createLifecycleAwareWindowRecomposer(MotionSetting.scale, lifecycle)
    setContent(content = content)
}

/** Settings › This phone: the switch, with what it does, and, while it was never touched, whose word it follows. */
@Composable
fun MotionRow() {
    val on = MotionSetting.on
    val press = remember { MutableInteractionSource() }
    Hairline()
    Row(Modifier.fillMaxWidth().switchRow(on, interaction = press) { MotionSetting.choose(it) }.padding(end = 16.dp, top = 11.dp, bottom = 11.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(t("Motion", "动态效果"), style = MaterialTheme.typography.bodyLarge)
            Text(
                when {
                    on -> t("Pages, lists and buttons move as they change. Off: everything changes at once.", "页面、列表和按钮变化时有过渡动画。关闭后一切直接切换。")
                    MotionSetting.chosen == null -> t("Off, as Android's animations are removed on this phone. Turn on to have them in Aide.", "已关闭：这台手机的系统设置移除了动画。打开后，Aide 里仍会有动画。")
                    else -> t("Off: everything changes at once.", "已关闭：一切直接切换，没有动画。")
                },
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        HSpace(12)
        IosSwitch(checked = on, onCheckedChange = null, interaction = press)
    }
}
