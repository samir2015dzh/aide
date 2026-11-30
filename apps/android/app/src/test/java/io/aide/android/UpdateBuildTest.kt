package io.aide.android

import io.aide.android.model.AndroidRelease
import io.aide.android.model.AppUpdate
import io.aide.android.model.UpdateFailure
import io.aide.android.model.releasePublicKey
import io.aide.android.model.versionCodeOf
import io.aide.android.ui.updateFailureText
import io.aide.android.ui.updateLine
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.util.Locale

/**
 * 工单 #192, what the build puts in the app: the versionCode build.gradle.kts computes is versionCodeOf's (the
 * release's build runs this with its own version, so its APK installs over the last); the key the app checks the
 * feed with is scripts/release-pubkey.pem's; and what Settings › This phone says of an update, in both languages.
 */
class UpdateBuildTest {
    private val locale = Locale.getDefault()

    @After fun restoreLocale() = Locale.setDefault(locale)

    @Test fun theBuildsVersionCodeIsTheAppsFormulas() {
        assertEquals(versionCodeOf(BuildConfig.VERSION_NAME), BuildConfig.VERSION_CODE)
    }

    @Test fun theAppChecksTheFeedWithTheReleaseKey() {
        // The tests run in apps/android/app.
        val pem = File("../../../scripts/release-pubkey.pem").readText()
        assertArrayEquals(releasePublicKey(pem).encoded, releasePublicKey(BuildConfig.RELEASE_PUBLIC_KEY).encoded)
    }

    @Test fun settingsSaysWhereTheUpdateIs() {
        val r = AndroidRelease("1.4.0", "https://example.invalid/Aide-1.4.0.apk", "0".repeat(64), 104_857_600, "https://example.invalid/v1.4.0")
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        assertEquals("开发版：不检查更新。", updateLine(AppUpdate.Off))
        assertEquals("", updateLine(AppUpdate.Idle))
        assertEquals("已是最新版本。", updateLine(AppUpdate.Current))
        assertEquals("新版本 1.4.0 已发布（100.0 MB）。", updateLine(AppUpdate.Available(r)))
        assertEquals("正在下载 1.4.0… 25%", updateLine(AppUpdate.Downloading(r, 26_214_400)))
        assertTrue(updateLine(AppUpdate.Ready(r, "/cache/update/Aide-1.4.0.apk")).contains("Android 会请你确认"))
        assertEquals("更新信息没有 Aide 发布密钥的签名，已忽略。", updateLine(AppUpdate.Failed(UpdateFailure.Unsigned, "")))
        Locale.setDefault(Locale.US)
        assertEquals("Version 1.4.0 is out (100.0 MB).", updateLine(AppUpdate.Available(r)))
        assertTrue(updateLine(AppUpdate.Installing(r, "")).contains("Android’s installer"))
        // Every failure is said, in both languages.
        for (f in UpdateFailure.entries) {
            Locale.setDefault(Locale.US)
            val en = updateFailureText(f)
            Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
            assertTrue(f.name, en.isNotEmpty() && updateFailureText(f).isNotEmpty() && en != updateFailureText(f))
        }
    }
}
