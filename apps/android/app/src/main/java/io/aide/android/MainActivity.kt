package io.aide.android

import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
import android.view.View
import android.view.ViewTreeObserver
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import io.aide.android.model.AppModel
import io.aide.android.model.Notice
import io.aide.android.push.Push
import io.aide.android.ui.AideTheme
import io.aide.android.ui.Root
import io.aide.android.ui.t

/** Whether the splash leaves with its animation: not with the system's animations off (animator duration scale 0, 工单 #297). */
internal fun splashExitAnimated(animatorScale: Float): Boolean = animatorScale > 0f

/** The app's one window. */
class MainActivity : ComponentActivity() {
    private val model get() = (application as AideApp).model

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        holdSplash()
        leaveSplash()
        enableEdgeToEdge()
        setContent { AideTheme { Root(model) } }
        if (savedInstanceState == null) handle(intent)
        // A newer release, looked for at most once a day (update/Updater.kt); only a new version is said.
        model.updates.checkQuietly { r ->
            model.say(Notice(t("Aide ${r.version} is out.", "Aide ${r.version} 已发布。"), t("Update", "去更新")) { model.openSettings() })
        }
        // The leave to notify is asked for once logged in, with what it is for (ui/Connection.kt NotificationAsk, 工单 #288).
    }

    /**
     * Android 12 and later show their splash (res/values-v31/themes.xml) until the first frame: the first frame waits
     * while the core starts (工单 #288), up to a couple of seconds, so the first screen follows with no spinner between.
     */
    private fun holdSplash() {
        if (Build.VERSION.SDK_INT < 31) return
        val content = findViewById<View>(android.R.id.content)
        val until = SystemClock.uptimeMillis() + SPLASH_MAX_MS
        content.viewTreeObserver.addOnPreDrawListener(object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                // A cancelled draw is tried again next frame.
                if (model.phase.value == AppModel.Phase.Starting && SystemClock.uptimeMillis() < until) return false
                content.viewTreeObserver.removeOnPreDrawListener(this)
                return true
            }
        })
    }

    /**
     * The splash leaves (工单 #297): its mark shrinks a little as the splash fades, a quarter of a second, onto the first
     * screen; at once with the system's animations off.
     */
    private fun leaveSplash() {
        if (Build.VERSION.SDK_INT < 31) return
        splashScreen.setOnExitAnimationListener { view ->
            if (!splashExitAnimated(Settings.Global.getFloat(contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f))) {
                view.remove()
                return@setOnExitAnimationListener
            }
            view.iconView?.animate()?.scaleX(0.8f)?.scaleY(0.8f)?.setDuration(SPLASH_EXIT_MS)?.start()
            view.animate().alpha(0f).setDuration(SPLASH_EXIT_MS).withEndAction { view.remove() }.start()
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handle(intent)
    }

    /** A notification the app showed, tapped: what it is about; an agent's doorbell link (工单 #228): its approval. */
    private fun handle(intent: Intent?) {
        if (intent == null || intent.getBooleanExtra(EXTRA_HANDLED, false)) return
        val data = intent.data
        if (data?.scheme == "aide" && data.host == "wake") {
            intent.putExtra(EXTRA_HANDLED, true)
            data.getQueryParameter("code")?.takeIf { it.isNotEmpty() }?.let { model.openWake(code = it) }
            return
        }
        Push.target(intent)?.let {
            intent.putExtra(EXTRA_HANDLED, true)
            model.open(it)
        }
    }

    companion object {
        private const val SPLASH_MAX_MS = 2_000L
        private const val SPLASH_EXIT_MS = 250L
        private const val EXTRA_HANDLED = "io.aide.android.EXTRA_INTENT_HANDLED"
    }
}
