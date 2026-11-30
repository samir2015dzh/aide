package io.aide.android.update

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import io.aide.android.AideApp
import io.aide.android.BuildConfig
import io.aide.android.model.AndroidRelease
import io.aide.android.model.AppUpdate
import io.aide.android.model.UpdateException
import io.aide.android.model.UpdateFailure
import io.aide.android.model.checksForUpdates
import io.aide.android.model.newerVersion
import io.aide.android.model.quietCheckDue
import io.aide.android.model.releasePublicKey
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

/**
 * The app's updates (工单 #192, docs/android-app.md §6.2): it reads the latest release's signed feed (ReleaseSource)
 * quietly at its start, at most once a day, or when asked in Settings › This phone; downloads the APK the feed
 * names into its cache, checked against the feed's size and SHA-256; and hands it to Android's installer (a
 * PackageInstaller session), which always asks the owner to confirm. A development build never checks.
 */
class Updater(
    private val context: Context,
    private val scope: CoroutineScope,
    /** The running app's version. */
    val current: String = BuildConfig.VERSION_NAME,
    // GitHub's latest release, checked with the release key's public half (scripts/release-pubkey.pem, put in
    // BuildConfig by app/build.gradle.kts); the tests give a server and a key of their own.
    newSource: () -> ReleaseSource = { ReleaseSource(releasePublicKey(BuildConfig.RELEASE_PUBLIC_KEY)) },
    // Where the APK is written into Android's installer; the tests give the main thread's, so the session is
    // there once the app says Installing.
    private val installOn: CoroutineDispatcher = Dispatchers.IO,
) {
    private val prefs = context.getSharedPreferences("updates", Context.MODE_PRIVATE)
    private val _state = MutableStateFlow<AppUpdate>(if (checksForUpdates(current)) AppUpdate.Idle else AppUpdate.Off)
    val state = _state.asStateFlow()
    private val source by lazy(newSource)
    private var job: Job? = null

    private val busy get() = job?.isActive == true || _state.value is AppUpdate.Installing

    /**
     * At the app's start: a check at most once a day, which says nothing unless it finds a newer version (found
     * then tells the owner); a failure shows nowhere, and the next day's start tries again.
     */
    fun checkQuietly(found: (AndroidRelease) -> Unit) {
        val now = System.currentTimeMillis()
        if (_state.value != AppUpdate.Idle || busy || !quietCheckDue(prefs.getLong(LAST_CHECK, 0), now)) return
        prefs.edit().putLong(LAST_CHECK, now).apply()
        job = scope.launch {
            when (val u = latest()) {
                is AppUpdate.Available -> {
                    _state.value = u
                    found(u.release)
                }
                is AppUpdate.Failed -> Unit
                else -> _state.value = u
            }
        }
    }

    /** Check for updates, asked for: says what came of it, a failure too. */
    fun check() {
        if (_state.value == AppUpdate.Off || busy) return
        prefs.edit().putLong(LAST_CHECK, System.currentTimeMillis()).apply()
        job = scope.launch {
            _state.value = AppUpdate.Checking
            _state.value = latest()
        }
    }

    private suspend fun latest(): AppUpdate = withContext(Dispatchers.IO) {
        try {
            val r = source.latest()
            if (newerVersion(r.version, current)) AppUpdate.Available(r) else AppUpdate.Current
        } catch (e: UpdateException) {
            AppUpdate.Failed(e.reason, e.message.orEmpty())
        } catch (e: Exception) {
            // The key in the build or the system's crypto: not the network, but nothing to retry either.
            AppUpdate.Failed(UpdateFailure.BadFeed, e.message ?: e.javaClass.simpleName)
        }
    }

    /**
     * Download and install: the APK into the cache (Downloading, with its progress), checked; then, when Android
     * lets the app install (mayInstall), its installer. Otherwise it waits Ready, for the owner to allow it.
     */
    fun downloadAndInstall(release: AndroidRelease) {
        if (busy) return
        job = scope.launch {
            _state.value = AppUpdate.Downloading(release, 0)
            val dir = File(context.cacheDir, "update").apply {
                deleteRecursively()
                mkdirs()
            }
            val apk = File(dir, "Aide-${release.version}.apk")
            _state.value = try {
                withContext(Dispatchers.IO) {
                    var shown = -1L
                    source.download(release, apk) { done ->
                        // The state at each percent, not each 64 KB.
                        val percent = done * 100 / release.size
                        if (percent != shown) {
                            shown = percent
                            _state.value = AppUpdate.Downloading(release, done)
                        }
                    }
                }
                AppUpdate.Ready(release, apk.path)
            } catch (e: UpdateException) {
                AppUpdate.Failed(e.reason, e.message.orEmpty(), release)
            }
            (_state.value as? AppUpdate.Ready)?.let { if (mayInstall()) installNow(it) }
        }
    }

    /** Whether the owner lets Aide install apps ("Install unknown apps"); without it the installer refuses. */
    fun mayInstall(): Boolean = context.packageManager.canRequestPackageInstalls()

    /**
     * The downloaded APK to Android's installer, in a session; its answer comes to InstallStatus. Android asks
     * the owner to confirm (always: Aide is not the system's installer), then replaces and restarts the app.
     */
    fun install() {
        val ready = _state.value as? AppUpdate.Ready ?: return
        if (busy) return
        job = scope.launch { installNow(ready) }
    }

    private suspend fun installNow(ready: AppUpdate.Ready) {
        _state.value = AppUpdate.Installing(ready.release, ready.apk)
        try {
            withContext(installOn) { commit(File(ready.apk)) }
        } catch (e: Exception) {
            _state.value = AppUpdate.Failed(UpdateFailure.Install, e.message ?: e.javaClass.simpleName, ready.release)
        }
    }

    private fun commit(apk: File) {
        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(context.packageName)
            setSize(apk.length())
        }
        val id = installer.createSession(params)
        installer.openSession(id).use { session ->
            session.openWrite("aide.apk", 0, apk.length()).use { out ->
                apk.inputStream().use { it.copyTo(out) }
                session.fsync(out)
            }
            // To the app's own receiver, which isn't exported: an intent another app sent could otherwise
            // name an activity for the app to start.
            val status = PendingIntent.getBroadcast(
                context, id, Intent(context, InstallStatus::class.java),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
            )
            session.commit(status.intentSender)
        }
    }

    /** What the installer answered (InstallStatus). */
    internal fun installStatus(intent: Intent) {
        val installing = _state.value as? AppUpdate.Installing
        when (val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            // Android's confirmation, which the app shows: the owner installs, or cancels.
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                val confirm = if (Build.VERSION.SDK_INT >= 33) {
                    intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                } else {
                    @Suppress("DEPRECATION")
                    intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
                }
                val failed = if (confirm == null) {
                    "the installer gave no confirmation to show"
                } else {
                    try {
                        context.startActivity(confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                        null
                    } catch (e: Exception) {
                        e.message ?: e.javaClass.simpleName
                    }
                }
                if (failed != null && installing != null) _state.value = AppUpdate.Failed(UpdateFailure.Install, failed, installing.release)
            }
            // The new version replaces this process: nothing to show.
            PackageInstaller.STATUS_SUCCESS -> Unit
            // Cancelled: installed when the owner asks again.
            PackageInstaller.STATUS_FAILURE_ABORTED -> if (installing != null) _state.value = AppUpdate.Ready(installing.release, installing.apk)
            else -> if (installing != null) {
                _state.value = AppUpdate.Failed(UpdateFailure.Install, intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "status $status", installing.release)
            }
        }
    }

    private companion object {
        const val LAST_CHECK = "lastCheck"
    }
}

/** Where Android's installer answers an install the app asked for (AndroidManifest.xml: not exported). */
class InstallStatus : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        // Always the app's own Application, but for the tests' (Robolectric's installer answers at once).
        (context.applicationContext as? AideApp)?.model?.updates?.installStatus(intent)
    }
}
