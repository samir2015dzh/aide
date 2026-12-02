package io.aide.android

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import io.aide.android.push.Push
import io.aide.android.ui.AideTheme
import io.aide.android.ui.Root
import io.aide.android.ui.t

/** The app's one window. */
class MainActivity : ComponentActivity() {
    private val model get() = (application as AideApp).model

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent { AideTheme { Root(model) } }
        if (savedInstanceState == null) handle(intent)
        // A newer release, looked for at most once a day (update/Updater.kt); only a new version is said.
        model.updates.checkQuietly { r ->
            model.say(t("Aide ${r.version} is out: update it in Settings.", "Aide ${r.version} 已发布：可在「设置」里更新。"))
        }
        // Notifications need the person's leave on Android 13 and later.
        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            registerForActivityResult(ActivityResultContracts.RequestPermission()) {}.launch(Manifest.permission.POST_NOTIFICATIONS)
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
        private const val EXTRA_HANDLED = "io.aide.android.EXTRA_INTENT_HANDLED"
    }
}
