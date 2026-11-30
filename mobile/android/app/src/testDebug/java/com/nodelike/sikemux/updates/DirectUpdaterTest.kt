package com.nodelike.sikemux.updates

import com.nodelike.sikemux.core.Versions
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import org.junit.jupiter.api.io.TempDir
import java.io.File

class DirectUpdaterTest {
    private val validSha = "a".repeat(64)

    @Test
    fun `versionCode comparison accepts upgrades and rejects downgrades`() {
        val upgrade =
            DirectRelease(
                version = "0.2.2-nightly.4",
                versionCode = 202004,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/mobile-v0.2.2-nightly.4/app.apk",
                sha256 = validSha,
                minVersion = "0.2.0",
            )
        val available =
            DirectVerifier.evaluateCandidate(
                release = upgrade,
                currentVersionCode = 201999,
                currentVersionName = "0.2.1",
                channel = UpdateChannel.Nightly,
            )
        val accepted = assertInstanceOf(CandidateDecision.UpdateAvailable::class.java, available)
        assertFalse(accepted.mandatory)

        val same =
            DirectVerifier.evaluateCandidate(
                release = upgrade.copy(version = "0.2.1", versionCode = 201999),
                currentVersionCode = 201999,
                channel = UpdateChannel.Nightly,
            )
        assertEquals(CandidateDecision.UpToDate, same)

        val downgrade =
            DirectVerifier.evaluateCandidate(
                release = upgrade.copy(version = "0.2.1-nightly.1", versionCode = 201001),
                currentVersionCode = 201999,
                channel = UpdateChannel.Nightly,
            )
        assertInstanceOf(CandidateDecision.DowngradeRejected::class.java, downgrade)
    }

    @Test
    fun `channel resolution separates nightly and stable feeds and blocks cross-channel nightly on stable`() {
        assertEquals(UpdateChannel.Nightly, resolveUpdateChannel("nightly", "0.2.2-nightly.67"))
        assertEquals(UpdateChannel.Stable, resolveUpdateChannel("stable", "0.2.2"))
        assertEquals(UpdateChannel.Nightly, resolveUpdateChannel("", "0.2.2-nightly.67"))
        assertEquals(UpdateChannel.Stable, resolveUpdateChannel("", "0.2.2"))

        assertEquals(DirectVerifier.NIGHTLY_MANIFEST_URL, DirectVerifier.manifestUrlFor(UpdateChannel.Nightly))
        assertEquals(DirectVerifier.STABLE_MANIFEST_URL, DirectVerifier.manifestUrlFor(UpdateChannel.Stable))

        val nightlyRelease =
            DirectRelease(
                version = "0.2.3-nightly.1",
                versionCode = 203001,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/mobile-v0.2.3-nightly.1/app.apk",
                sha256 = validSha,
            )
        assertInstanceOf(
            CandidateDecision.InvalidMetadata::class.java,
            DirectVerifier.evaluateCandidate(
                release = nightlyRelease,
                currentVersionCode = 202999,
                currentVersionName = "0.2.2",
                channel = UpdateChannel.Stable,
            ),
        )

        val stableRelease =
            DirectRelease(
                version = "0.2.3",
                versionCode = 203999,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/mobile-v0.2.3/app.apk",
                sha256 = validSha,
            )
        assertInstanceOf(
            CandidateDecision.UpdateAvailable::class.java,
            DirectVerifier.evaluateCandidate(
                release = stableRelease,
                currentVersionCode = 202999,
                currentVersionName = "0.2.2",
                channel = UpdateChannel.Stable,
            ),
        )
    }

    @Test
    fun `computeVersionCode matches Gradle and Node release scheme`() {
        assertEquals(500003, Versions.computeVersionCode("0.5.0-nightly.3"))
        assertEquals(500999, Versions.computeVersionCode("0.5.0"))
        assertEquals(202068, Versions.computeVersionCode("0.2.2-nightly.68"))
        assertEquals("0.2.2-nightly.68", Versions.fromVersionCode(202068))
        assertEquals("0.2.2", Versions.fromVersionCode(202999))
        assertEquals(null, Versions.computeVersionCode("0.5.0-beta.1"))
        assertEquals(null, Versions.computeVersionCode("0.5.0-nightly.999"))
    }

    @Test
    fun `mandatory flag activates when installed version is below minVersion floor`() {
        val release =
            DirectRelease(
                version = "0.3.0-nightly.1",
                versionCode = 300001,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/nightly/app.apk",
                sha256 = validSha,
                minVersion = "0.2.5",
            )
        val decision =
            DirectVerifier.evaluateCandidate(
                release = release,
                currentVersionCode = 201999,
                currentVersionName = "0.2.1",
                channel = UpdateChannel.Nightly,
            )
        val accepted = assertInstanceOf(CandidateDecision.UpdateAvailable::class.java, decision)
        assertTrue(accepted.mandatory)
    }

    @Test
    fun `invalid metadata url digest or mismatched versionCode is rejected`() {
        val httpRelease =
            DirectRelease(
                version = "0.3.0",
                versionCode = 300999,
                apkUrl = "http://example.com/app.apk",
                sha256 = validSha,
            )
        assertInstanceOf(
            CandidateDecision.InvalidMetadata::class.java,
            DirectVerifier.evaluateCandidate(httpRelease, currentVersionCode = 201999),
        )

        val badSha = httpRelease.copy(apkUrl = "https://example.com/app.apk", sha256 = "not-a-sha")
        assertInstanceOf(
            CandidateDecision.InvalidMetadata::class.java,
            DirectVerifier.evaluateCandidate(badSha, currentVersionCode = 201999),
        )

        val mismatchedCode = httpRelease.copy(apkUrl = "https://example.com/app.apk", versionCode = 300001)
        assertInstanceOf(
            CandidateDecision.InvalidMetadata::class.java,
            DirectVerifier.evaluateCandidate(mismatchedCode, currentVersionCode = 201999),
        )
    }

    @Test
    fun `sha256 file verification matches exact bytes and rejects tampered files`(
        @TempDir tempDir: File,
    ) {
        val apk = File(tempDir, "test.apk").apply { writeBytes("sikemux-apk-payload".toByteArray()) }
        val expected = DirectVerifier.sha256FileHex(apk)
        assertEquals(64, expected.length)
        assertTrue(DirectVerifier.verifyFileSha256(apk, expected))
        assertTrue(DirectVerifier.verifyFileSha256(apk, expected.uppercase()))

        apk.writeBytes("sikemux-apk-tampered".toByteArray())
        assertFalse(DirectVerifier.verifyFileSha256(apk, expected))
    }

    @Test
    fun `certificate pin check enforces exact upload certificate match`() {
        val pin = DirectVerifier.PINNED_UPLOAD_CERT_SHA256
        assertTrue(DirectVerifier.verifyCertificatePin(listOf(pin)))
        assertTrue(DirectVerifier.verifyCertificatePin(listOf(pin.uppercase())))

        assertFalse(DirectVerifier.verifyCertificatePin(emptyList()))
        assertFalse(DirectVerifier.verifyCertificatePin(listOf("b".repeat(64))))
        assertFalse(DirectVerifier.verifyCertificatePin(listOf(pin, "c".repeat(64))))
    }

    @Test
    fun `cleanupStaleApks removes older apks and partial downloads while keeping newer staged apk`(
        @TempDir tempDir: File,
    ) {
        val updatesDir = File(tempDir, "updates").apply { mkdirs() }
        val older = File(updatesDir, "sikemux-202066.apk").apply { writeText("old") }
        val same = File(updatesDir, "sikemux-202067.apk").apply { writeText("same") }
        val partial = File(updatesDir, "sikemux-202068.apk.part").apply { writeText("part") }
        val newer = File(updatesDir, "sikemux-202068.apk").apply { writeText("new") }
        val junk = File(updatesDir, "random.tmp").apply { writeText("junk") }

        val updater =
            DirectUpdater(
                cacheDir = tempDir,
                certificateReader =
                    object : ApkCertificateReader {
                        override fun readSignerSha256HexList(apkFile: File): List<String> = emptyList()
                    },
                currentVersionCode = { 202067 },
                currentVersionName = { "0.2.2-nightly.67" },
            )
        updater.cleanupStaleApks()

        assertFalse(older.exists())
        assertFalse(same.exists())
        assertFalse(partial.exists())
        assertFalse(junk.exists())
        assertTrue(newer.exists())
    }

    @Test
    fun `downloadAndVerify refuses downgrade candidate before hitting network`(
        @TempDir tempDir: File,
    ) = runBlocking {
        val reader =
            object : ApkCertificateReader {
                override fun readSignerSha256HexList(apkFile: File): List<String> =
                    listOf(DirectVerifier.PINNED_UPLOAD_CERT_SHA256)
            }
        val updater =
            DirectUpdater(
                cacheDir = tempDir,
                certificateReader = reader,
                currentVersionCode = { 300999 },
                currentVersionName = { "0.3.0" },
            )
        val older =
            DirectRelease(
                version = "0.2.1",
                versionCode = 201999,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/nightly/old.apk",
                sha256 = validSha,
            )
        assertThrows<DirectVerificationException> {
            runBlocking { updater.downloadAndVerify(older) }
        }
    }
}
