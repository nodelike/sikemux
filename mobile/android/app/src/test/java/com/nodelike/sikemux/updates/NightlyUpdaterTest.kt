package com.nodelike.sikemux.updates

import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import org.junit.jupiter.api.io.TempDir
import java.io.File

class NightlyUpdaterTest {
    private val validSha = "a".repeat(64)

    @Test
    fun `versionCode comparison accepts upgrades and rejects downgrades`() {
        val upgrade =
            NightlyRelease(
                version = "0.2.2-nightly.4",
                versionCode = 202004,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/nightly/app.apk",
                sha256 = validSha,
                minVersion = "0.2.0",
            )
        val available =
            NightlyVerifier.evaluateCandidate(
                release = upgrade,
                currentVersionCode = 201999,
                currentVersionName = "0.2.1",
            )
        val accepted = assertInstanceOf(CandidateDecision.UpdateAvailable::class.java, available)
        assertFalse(accepted.mandatory)

        val same =
            NightlyVerifier.evaluateCandidate(
                release = upgrade.copy(versionCode = 201999),
                currentVersionCode = 201999,
            )
        assertEquals(CandidateDecision.UpToDate, same)

        val downgrade =
            NightlyVerifier.evaluateCandidate(
                release = upgrade.copy(versionCode = 201001),
                currentVersionCode = 201999,
            )
        assertInstanceOf(CandidateDecision.DowngradeRejected::class.java, downgrade)
    }

    @Test
    fun `mandatory flag activates when installed version is below minVersion floor`() {
        val release =
            NightlyRelease(
                version = "0.3.0-nightly.1",
                versionCode = 300001,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/nightly/app.apk",
                sha256 = validSha,
                minVersion = "0.2.5",
            )
        val decision =
            NightlyVerifier.evaluateCandidate(
                release = release,
                currentVersionCode = 201999,
                currentVersionName = "0.2.1",
            )
        val accepted = assertInstanceOf(CandidateDecision.UpdateAvailable::class.java, decision)
        assertTrue(accepted.mandatory)
    }

    @Test
    fun `invalid metadata url or digest is rejected`() {
        val httpRelease =
            NightlyRelease(
                version = "0.3.0",
                versionCode = 300999,
                apkUrl = "http://example.com/app.apk",
                sha256 = validSha,
            )
        assertInstanceOf(
            CandidateDecision.InvalidMetadata::class.java,
            NightlyVerifier.evaluateCandidate(httpRelease, currentVersionCode = 201999),
        )

        val badSha = httpRelease.copy(apkUrl = "https://example.com/app.apk", sha256 = "not-a-sha")
        assertInstanceOf(
            CandidateDecision.InvalidMetadata::class.java,
            NightlyVerifier.evaluateCandidate(badSha, currentVersionCode = 201999),
        )
    }

    @Test
    fun `sha256 file verification matches exact bytes and rejects tampered files`(
        @TempDir tempDir: File,
    ) {
        val apk = File(tempDir, "test.apk").apply { writeBytes("sikemux-apk-payload".toByteArray()) }
        val expected = NightlyVerifier.sha256FileHex(apk)
        assertEquals(64, expected.length)
        assertTrue(NightlyVerifier.verifyFileSha256(apk, expected))
        assertTrue(NightlyVerifier.verifyFileSha256(apk, expected.uppercase()))

        apk.writeBytes("sikemux-apk-tampered".toByteArray())
        assertFalse(NightlyVerifier.verifyFileSha256(apk, expected))
    }

    @Test
    fun `certificate pin check enforces exact upload certificate match`() {
        val pin = NightlyVerifier.PINNED_UPLOAD_CERT_SHA256
        assertTrue(NightlyVerifier.verifyCertificatePin(listOf(pin)))
        assertTrue(NightlyVerifier.verifyCertificatePin(listOf(pin.uppercase())))

        assertFalse(NightlyVerifier.verifyCertificatePin(emptyList()))
        assertFalse(NightlyVerifier.verifyCertificatePin(listOf("b".repeat(64))))
        assertFalse(NightlyVerifier.verifyCertificatePin(listOf(pin, "c".repeat(64))))
    }

    @Test
    fun `downloadAndVerify refuses downgrade candidate before hitting network`(
        @TempDir tempDir: File,
    ) = runBlocking {
        val reader =
            object : ApkCertificateReader {
                override fun readSignerSha256HexList(apkFile: File): List<String> =
                    listOf(NightlyVerifier.PINNED_UPLOAD_CERT_SHA256)
            }
        val updater =
            NightlyUpdater(
                cacheDir = tempDir,
                certificateReader = reader,
                currentVersionCode = { 300999 },
                currentVersionName = { "0.3.0" },
            )
        val older =
            NightlyRelease(
                version = "0.2.1",
                versionCode = 201999,
                apkUrl = "https://github.com/nodelike/sikemux/releases/download/nightly/old.apk",
                sha256 = validSha,
            )
        assertThrows<NightlyVerificationException> {
            runBlocking { updater.downloadAndVerify(older) }
        }
    }
}
