package io.aide.android

import io.aide.android.model.AndroidRelease
import io.aide.android.model.UpdateException
import io.aide.android.model.UpdateFailure
import io.aide.android.model.QUIET_CHECK_EVERY_MS
import io.aide.android.model.checksForUpdates
import io.aide.android.model.copyVerified
import io.aide.android.model.isVerifiedApk
import io.aide.android.model.keepsUpdateFile
import io.aide.android.model.newerVersion
import io.aide.android.model.parseAndroidFeed
import io.aide.android.model.quietCheckDue
import io.aide.android.model.releasePublicKey
import io.aide.android.model.signedBy
import io.aide.android.model.verifiedRelease
import io.aide.android.model.versionCodeOf
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.security.KeyPairGenerator
import java.security.MessageDigest
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.util.Base64

/**
 * 工单 #192: the app's updates, without Android. Versions give the versionCode Android compares and say which is
 * newer; the release's feed is read only once the release key's signature over it checks out; and a download is the
 * APK only when its size and SHA-256 are the feed's. The fixture under resources/update was written by
 * apps/android/scripts/feed.mjs and signed with a throwaway key whose public half is beside it.
 */
class AppUpdateTest {
    private fun resource(name: String): ByteArray = javaClass.getResourceAsStream("/update/$name")!!.use { it.readBytes() }

    private fun failure(block: () -> Unit): UpdateFailure {
        try {
            block()
        } catch (e: UpdateException) {
            return e.reason
        }
        fail("no UpdateException")
        throw AssertionError()
    }

    @Test fun theVersionCodeGrowsWithTheVersion() {
        assertEquals(1_002_003, versionCodeOf("1.2.3"))
        assertEquals(12_000, versionCodeOf("0.12.0"))
        assertEquals(2_100_000_000, versionCodeOf("2100.0.0"))
        // A pre-release takes its base version's; a development build or anything else is 1.
        assertEquals(1_002_003, versionCodeOf("1.2.3-rc1"))
        assertEquals(1, versionCodeOf("0.0.0-dev"))
        assertEquals(1, versionCodeOf("0.0.0-4f9e2a1c"))
        assertEquals(1, versionCodeOf("v1.2.3"))
        assertEquals(1, versionCodeOf("1.2"))
        assertEquals(1, versionCodeOf(""))
        val versions = listOf("0.0.1", "0.1.0", "0.1.1", "0.9.999", "0.10.0", "1.0.0", "1.0.1", "1.999.999", "2.0.0", "10.0.0")
        assertEquals(versions, versions.sortedBy { versionCodeOf(it) })
        assertTrue(versions.zipWithNext().all { (a, b) -> versionCodeOf(a) < versionCodeOf(b) })
    }

    @Test fun aVersionTheCodeCannotHoldIsRefusedNotNumberedWrongly() {
        for (v in listOf("1.1000.0", "1.0.1000", "2101.0.0", "2100.0.1")) {
            try {
                versionCodeOf(v)
                fail("$v gave a versionCode")
            } catch (e: IllegalArgumentException) {
                assertTrue(e.message.orEmpty(), e.message.orEmpty().contains(v))
            }
        }
    }

    @Test fun onlyAReleasedVersionChecksForUpdates() {
        assertTrue(checksForUpdates("1.2.3"))
        assertTrue(checksForUpdates("0.0.1"))
        assertTrue(checksForUpdates("0.3.0-rc1"))
        assertFalse(checksForUpdates("0.0.0-dev"))
        assertFalse(checksForUpdates("0.0.0-4f9e2a1c"))
        assertFalse(checksForUpdates("0.0.0"))
        assertFalse(checksForUpdates("dev"))
    }

    @Test fun versionsCompareAsTheDesktopCompares() {
        assertTrue(newerVersion("0.10.0", "0.9.1"))
        assertFalse(newerVersion("0.9.1", "0.10.0"))
        assertTrue(newerVersion("1.2.4", "1.2.3"))
        assertFalse(newerVersion("1.2.3", "1.2.3"))
        assertTrue(newerVersion("1.0.0", "1.0.0-beta.2"))
        assertFalse(newerVersion("1.0.0-beta.2", "1.0.0"))
        assertTrue(newerVersion("1.0.0-beta.10", "1.0.0-beta.2"))
        assertTrue(newerVersion("1.0.0-rc1", "1.0.0-beta.2"))
        assertTrue(newerVersion("1.2.3", "0.0.0-dev"))
        assertTrue(newerVersion("2.0", "1.9.9"))
    }

    @Test fun theFixtureFeedIsSignedByItsKeyAndNamesItsApk() {
        val feed = resource("RELEASES-android.json")
        val sig = resource("RELEASES-android.json.sig")
        val key = releasePublicKey(resource("fixture-pubkey.pem").decodeToString())
        val r = verifiedRelease(feed, sig, key)
        assertEquals(
            AndroidRelease(
                version = "1.2.3",
                url = "https://github.com/samir2015dzh/aide/releases/download/v1.2.3/Aide-1.2.3.apk",
                sha256 = "f5959268d4ce735bb91999ea51a131a15acf81cf0a13cacbe012d4b12208b03a",
                size = 51,
                notesUrl = "https://github.com/samir2015dzh/aide/releases/tag/v1.2.3",
            ),
            r,
        )
        // The APK it names passes the download's check.
        val apk = resource("apk-fixture.bin")
        val out = ByteArrayOutputStream()
        val seen = mutableListOf<Long>()
        copyVerified(ByteArrayInputStream(apk), out, r) { seen += it }
        assertArrayEquals(apk, out.toByteArray())
        assertEquals(51L, seen.last())
    }

    @Test fun aFeedNotSignedByTheReleaseKeyIsNeverRead() {
        val feed = resource("RELEASES-android.json")
        val sig = resource("RELEASES-android.json.sig")
        val key = releasePublicKey(resource("fixture-pubkey.pem").decodeToString())
        // Another key's, a changed feed, no signature, and bytes that are no signature at all.
        val other = newKeyPair()
        assertEquals(UpdateFailure.Unsigned, failure { verifiedRelease(feed, sig, other.public) })
        val changed = feed.decodeToString().replace("1.2.3", "1.2.4").encodeToByteArray()
        assertEquals(UpdateFailure.Unsigned, failure { verifiedRelease(changed, sig, key) })
        assertEquals(UpdateFailure.Unsigned, failure { verifiedRelease(feed, ByteArray(0), key) })
        assertEquals(UpdateFailure.Unsigned, failure { verifiedRelease(feed, "not a signature".encodeToByteArray(), key) })
    }

    @Test fun aFeedSignedHereChecksOutWithItsKeyOnly() {
        val pair = newKeyPair()
        val feed = """{"version":"3.0.0","url":"https://example.invalid/Aide-3.0.0.apk","sha256":"${"ab".repeat(32)}","size":1048576,"notesUrl":"https://example.invalid/v3.0.0"}"""
            .encodeToByteArray()
        val sig = Signature.getInstance("SHA256withECDSA").run {
            initSign(pair.private)
            update(feed)
            sign()
        }
        // As the build passes it: the base64 body of the key's SubjectPublicKeyInfo, without the PEM lines.
        val key = releasePublicKey(Base64.getEncoder().encodeToString(pair.public.encoded))
        assertTrue(signedBy(key, feed, sig))
        assertEquals("3.0.0", verifiedRelease(feed, sig, key).version)
        assertFalse(signedBy(newKeyPair().public, feed, sig))
        feed[10] = 'X'.code.toByte()
        assertFalse(signedBy(key, feed, sig))
    }

    @Test fun aSignedFeedIsCheckedFieldByField() {
        val good = mapOf(
            "version" to "\"1.2.3\"",
            "url" to "\"https://example.invalid/Aide-1.2.3.apk\"",
            "sha256" to "\"${"0f".repeat(32)}\"",
            "size" to "1000",
            "notesUrl" to "\"https://example.invalid/v1.2.3\"",
        )
        fun feed(vararg change: Pair<String, String?>): String {
            val m = good.toMutableMap()
            for ((k, v) in change) if (v == null) m.remove(k) else m[k] = v
            return m.entries.joinToString(",", "{", "}") { "\"${it.key}\":${it.value}" }
        }
        assertEquals(1000L, parseAndroidFeed(feed()).size)
        // Unknown fields are allowed: a later feed may say more.
        assertEquals("1.2.3", parseAndroidFeed(feed("notes" to "\"more\"")).version)
        for (bad in listOf(
            "not json",
            "[]",
            feed("version" to null),
            feed("version" to "\"latest\""),
            feed("version" to "\"v1.2.3\""),
            feed("url" to "\"http://example.invalid/Aide.apk\""),
            feed("url" to "\"file:///sdcard/Aide.apk\""),
            feed("url" to "42"),
            // https:// but no address OkHttp can fetch: its download would throw, not fail (工单 #192).
            feed("url" to "\"https://\""),
            feed("url" to "\"https://example.invalid:99999/Aide.apk\""),
            feed("sha256" to "\"${"0F".repeat(32)}\""),
            feed("sha256" to "\"abc\""),
            feed("size" to "\"1000\""),
            feed("size" to "0"),
            feed("size" to "-5"),
            feed("size" to "${1L shl 40}"),
            feed("notesUrl" to null),
        )) {
            assertEquals(bad, UpdateFailure.BadFeed, failure { parseAndroidFeed(bad) })
        }
    }

    @Test fun aDownloadIsTheApkOnlyWithTheFeedsSizeAndHash() {
        val apk = "the APK".repeat(50_000).encodeToByteArray()
        val sha = MessageDigest.getInstance("SHA-256").digest(apk).joinToString("") { "%02x".format(it) }
        val r = AndroidRelease("1.0.0", "https://example.invalid/a.apk", sha, apk.size.toLong(), "https://example.invalid/n")
        copyVerified(ByteArrayInputStream(apk), ByteArrayOutputStream(), r)
        // One byte changed, cut short, one byte more, or the feed's hash for another file.
        val changed = apk.copyOf().also { it[1234] = (it[1234] + 1).toByte() }
        assertEquals(UpdateFailure.Mismatch, failure { copyVerified(ByteArrayInputStream(changed), ByteArrayOutputStream(), r) })
        assertEquals(UpdateFailure.Mismatch, failure { copyVerified(ByteArrayInputStream(apk.copyOf(apk.size - 1)), ByteArrayOutputStream(), r) })
        val longer = ByteArrayOutputStream()
        assertEquals(UpdateFailure.Mismatch, failure { copyVerified(ByteArrayInputStream(apk + 0.toByte()), longer, r) })
        // It stops at the feed's size: nothing past it is written.
        assertTrue(longer.size() <= apk.size)
        assertEquals(UpdateFailure.Mismatch, failure { copyVerified(ByteArrayInputStream(apk), ByteArrayOutputStream(), r.copy(sha256 = "0".repeat(64))) })
    }

    @Test fun aKeptApkIsReusedOnlyWhileStillTheFeedsApk() {
        val apk = "the APK".repeat(1000).encodeToByteArray()
        val sha = MessageDigest.getInstance("SHA-256").digest(apk).joinToString("") { "%02x".format(it) }
        val r = AndroidRelease("1.0.0", "https://example.invalid/a.apk", sha, apk.size.toLong(), "https://example.invalid/n")
        val file = File.createTempFile("aide-update", ".apk")
        try {
            file.writeBytes(apk)
            assertTrue(isVerifiedApk(file, r))
            file.writeBytes(apk.copyOf().also { it[10] = (it[10] + 1).toByte() })
            assertFalse(isVerifiedApk(file, r))
            file.writeBytes(apk.copyOf(apk.size - 1))
            assertFalse(isVerifiedApk(file, r))
            file.delete()
            assertFalse(isVerifiedApk(file, r))
        } finally {
            file.delete()
        }
    }

    @Test fun theUpdateCacheKeepsOnlyANewerVersionsApk() {
        assertTrue(keepsUpdateFile("Aide-1.2.3.apk", "1.2.2"))
        assertTrue(keepsUpdateFile("Aide-1.2.3.apk", "1.2.3-rc1"))
        // Installed (the app now runs it), or older.
        assertFalse(keepsUpdateFile("Aide-1.2.3.apk", "1.2.3"))
        assertFalse(keepsUpdateFile("Aide-1.2.2.apk", "1.2.3"))
        // Not a download the app names.
        for (name in listOf("Aide-latest.apk", "Aide-1.2.3.apk.tmp", "other.apk", "Aide-.apk", "")) assertFalse(name, keepsUpdateFile(name, "1.0.0"))
    }

    @Test fun theQuietCheckRunsAtMostOnceADay() {
        val now = 1_800_000_000_000L
        assertTrue(quietCheckDue(0, now))
        assertFalse(quietCheckDue(now - 60_000, now))
        assertFalse(quietCheckDue(now - QUIET_CHECK_EVERY_MS + 1, now))
        assertTrue(quietCheckDue(now - QUIET_CHECK_EVERY_MS, now))
        // The clock went back: the last check's time can't be trusted.
        assertTrue(quietCheckDue(now + 60_000, now))
    }

    private fun newKeyPair() = KeyPairGenerator.getInstance("EC").run {
        initialize(ECGenParameterSpec("secp256r1"))
        generateKeyPair()
    }
}
