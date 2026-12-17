package io.aide.android.update

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import io.aide.android.AideApp
import io.aide.android.BuildConfig
import io.aide.android.model.AndroidRelease
import io.aide.android.model.AppUpdate
import io.aide.android.model.UpdateException
import io.aide.android.model.UpdateFailure
import io.aide.android.model.checksForUpdates
import io.aide.android.model.isVerifiedApk
import io.aide.android.model.keepsUpdateFile
import io.aide.android.model.newerVersion
import io.aide.android.model.quietCheckDue
import io.aide.android.model.releasePublicKey
import io.aide.android.model.updateApkName
import kotlinx.coroutines.CancellationException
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
    // Whether the app is in front: only then does Android show the installer's confirmation the app starts (from
    // the background, Android 10 and later drop it without a word); the tests say.
    private val inFront: () -> Boolean = { ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED) },
) {
    private val prefs = context.getSharedPreferences("updates", Context.MODE_PRIVATE)
    private val _state = MutableStateFlow<AppUpdate>(if (checksForUpdates(current)) AppUpdate.Idle else AppUpdate.Off)
    val state = _state.asStateFlow()
    private val source by lazy(newSource)
    private var job: Job? = null
    /**
     * The download under way (工单 #297 #19): its request, called off by Cancel, and its number; what an older one reports
     * after it was called off is not this one's. stopped: the one called off, until its blocking read gave up, which the
     * next download waits for, so two never write the same file.
     */
    @Volatile private var call: okhttp3.Call? = null
    @Volatile private var download = 0
    private var stopped: Job? = null
    /** The installer session last created, whose answer installStatus takes; -1 before any. */
    @Volatile private var sessionId = -1
    private val dir get() = File(context.cacheDir, "update")

    // Installing waits on the owner's answer, which may never come (工单 #192): it holds nothing back.
    private val busy get() = job?.isActive == true

    init {
        // An APK downloaded before is kept only while it is newer than this version (a later Download and Install
        // uses it): the one just installed, or an older one, goes (工单 #192).
        scope.launch(Dispatchers.IO) {
            runCatching { dir.listFiles()?.forEach { if (!keepsUpdateFile(it.name, current)) it.deleteRecursively() } }
        }
    }

    /**
     * At the app's start: a check at most once a day, which says nothing unless it finds a newer version (found
     * then tells the owner); a failure shows nowhere, and the next day's start tries again.
     */
    fun checkQuietly(found: (AndroidRelease) -> Unit) {
        val now = System.currentTimeMillis()
        if (_state.value != AppUpdate.Idle || busy || !quietCheckDue(prefs.getLong(LAST_CHECK, 0), now)) return
        prefs.edit().putLong(LAST_CHECK, now).apply()
        job = scope.launch {
            // Checking meanwhile, as Settings shows it: Check for Updates waits for it (工单 #192).
            _state.value = AppUpdate.Checking
            when (val u = latest()) {
                is AppUpdate.Available -> {
                    _state.value = u
                    found(u.release)
                }
                is AppUpdate.Failed -> _state.value = AppUpdate.Idle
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
     * lets the app install (mayInstall) and the app is in front, its installer. Otherwise it waits Ready, for the
     * owner to allow it or tap Install. The release's APK already in the cache (an install that failed), still its
     * size and SHA-256, is installed without downloading it again.
     */
    fun downloadAndInstall(release: AndroidRelease) {
        if (busy) return
        val mine = ++download
        val before = stopped
        job = scope.launch {
            _state.value = AppUpdate.Downloading(release, 0)
            before?.join()
            val apk = File(dir, updateApkName(release.version))
            val end = try {
                withContext(Dispatchers.IO) {
                    if (!isVerifiedApk(apk, release)) {
                        dir.deleteRecursively()
                        dir.mkdirs()
                        var shown = -1L
                        source.download(release, apk, { call = it }) { done ->
                            // The state at each percent, not each 64 KB; none from a download called off.
                            val percent = done * 100 / release.size
                            if (percent != shown && mine == download) {
                                shown = percent
                                _state.value = AppUpdate.Downloading(release, done)
                            }
                        }
                    }
                }
                AppUpdate.Ready(release, apk.path)
            } catch (e: UpdateException) {
                AppUpdate.Failed(e.reason, e.message.orEmpty(), release)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                // Anything else is a failure to try again, not the app's crash (工单 #192).
                apk.delete()
                AppUpdate.Failed(UpdateFailure.Network, e.message ?: e.javaClass.simpleName, release)
            }
            // Called off meanwhile: the release is offered again (cancelDownload), not this download's end.
            if (mine != download) return@launch
            _state.value = end
            // A download that ended in the background waits Ready: Android wouldn't show the confirmation.
            (end as? AppUpdate.Ready)?.let { if (mayInstall() && inFront()) installNow(it) }
        }
    }

    /** The download stopped by the owner (工单 #288): what was fetched is dropped, and the release is offered again. */
    fun cancelDownload() {
        val d = _state.value as? AppUpdate.Downloading ?: return
        download++
        call?.cancel()
        stopped = job
        job?.cancel()
        job = null
        runCatching { dir.deleteRecursively() }
        _state.value = AppUpdate.Available(d.release)
    }

    /** Whether the owner lets Aide install apps ("Install unknown apps"); without it the installer refuses. */
    fun mayInstall(): Boolean = context.packageManager.canRequestPackageInstalls()

    /**
     * The downloaded APK to Android's installer, in a session; its answer comes to InstallStatus. Android asks
     * the owner to confirm (always: Aide is not the system's installer), then replaces and restarts the app. Also
     * while Installing (Install Again): the confirmation may never have shown, or been left unanswered (工单 #192).
     */
    fun install() {
        val ready = when (val s = _state.value) {
            is AppUpdate.Ready -> s
            is AppUpdate.Installing -> AppUpdate.Ready(s.release, s.apk)
            else -> return
        }
        if (busy) return
        job = scope.launch { installNow(ready) }
    }

    private suspend fun installNow(ready: AppUpdate.Ready) {
        _state.value = AppUpdate.Installing(ready.release, ready.apk)
        val apk = File(ready.apk)
        try {
            withContext(installOn) {
                // Checked again: it may have waited in the cache since its download.
                if (!isVerifiedApk(apk, ready.release)) {
                    apk.delete()
                    throw UpdateException(UpdateFailure.Mismatch, "${apk.name}: no longer the release's APK")
                }
                commit(apk)
            }
        } catch (e: UpdateException) {
            _state.value = AppUpdate.Failed(e.reason, e.message.orEmpty(), ready.release)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            _state.value = AppUpdate.Failed(UpdateFailure.Install, e.message ?: e.javaClass.simpleName, ready.release)
        }
    }

    private fun commit(apk: File) {
        val installer = context.packageManager.packageInstaller
        // An earlier session still waiting on the owner (Install Again): this one takes its place.
        if (sessionId != -1) runCatching { installer.abandonSession(sessionId) }
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(context.packageName)
            setSize(apk.length())
        }
        val id = installer.createSession(params)
        sessionId = id
        try {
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
        } catch (e: Exception) {
            // Not committed: nothing else would ever end the session (工单 #192).
            runCatching { installer.abandonSession(id) }
            throw e
        }
    }

    /** What the installer answered (InstallStatus). */
    internal fun installStatus(intent: Intent) {
        // A session Install Again replaced: not this install's answer.
        val id = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1)
        if (id != -1 && id != sessionId) return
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
                } else if (!inFront()) {
                    // Android would drop the confirmation without a word: Install, once back (工单 #192).
                    if (installing != null) _state.value = AppUpdate.Ready(installing.release, installing.apk)
                    null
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
            // Failed: the checked APK stays in the cache, for Try Again (downloadAndInstall) without a download.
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
