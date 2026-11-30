package com.nodelike.sikemux.updates

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.Versions
import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

sealed interface CandidateDecision {
    data object UpToDate : CandidateDecision

    data class DowngradeRejected(
        val currentVersionCode: Int,
        val remoteVersionCode: Int,
    ) : CandidateDecision

    data class InvalidMetadata(val reason: String) : CandidateDecision

    data class UpdateAvailable(
        val release: NightlyRelease,
        val mandatory: Boolean,
    ) : CandidateDecision
}

class NightlyVerificationException(
    override val message: String,
) : Exception(message)

interface ApkCertificateReader {
    fun readSignerSha256HexList(apkFile: File): List<String>
}

class AndroidApkCertificateReader(
    private val context: Context,
) : ApkCertificateReader {
    @Suppress("DEPRECATION")
    override fun readSignerSha256HexList(apkFile: File): List<String> {
        val pm = context.packageManager
        val info =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.getPackageArchiveInfo(
                    apkFile.absolutePath,
                    PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES.toLong()),
                )
            } else {
                pm.getPackageArchiveInfo(apkFile.absolutePath, PackageManager.GET_SIGNING_CERTIFICATES)
            } ?: return emptyList()
        val signingInfo = info.signingInfo ?: return emptyList()
        val signatures =
            if (signingInfo.hasMultipleSigners()) {
                signingInfo.apkContentsSigners
            } else {
                signingInfo.signingCertificateHistory
            } ?: return emptyList()
        return signatures.map { sig -> NightlyVerifier.sha256BytesHex(sig.toByteArray()) }
    }
}

object NightlyVerifier {
    const val PINNED_UPLOAD_CERT_SHA256 =
        "4b29a5636b54e630aee1a7037c2cf4f182b7a140ffed36c6a38cafdd2529b32b"

    private val HEX_64_REGEX = Regex("""^[0-9a-f]{64}$""")
    private const val STREAM_BUFFER_BYTES = 16 * 1024

    fun evaluateCandidate(
        release: NightlyRelease,
        currentVersionCode: Int,
        currentVersionName: String? = null,
    ): CandidateDecision {
        if (release.version.isBlank() || release.versionCode <= 0) {
            return CandidateDecision.InvalidMetadata("Release metadata is missing version information.")
        }
        if (!release.apkUrl.startsWith("https://")) {
            return CandidateDecision.InvalidMetadata("Release download URL must use HTTPS.")
        }
        val normalizedSha = release.sha256.trim().lowercase()
        if (!HEX_64_REGEX.matches(normalizedSha)) {
            return CandidateDecision.InvalidMetadata("Release metadata has an invalid SHA-256 digest.")
        }
        if (release.versionCode < currentVersionCode) {
            return CandidateDecision.DowngradeRejected(
                currentVersionCode = currentVersionCode,
                remoteVersionCode = release.versionCode,
            )
        }
        if (release.versionCode == currentVersionCode) {
            return CandidateDecision.UpToDate
        }
        val mandatory =
            isMandatoryFloor(
                currentVersionName = currentVersionName ?: Versions.fromVersionCode(currentVersionCode),
                minVersion = release.minVersion,
            )
        return CandidateDecision.UpdateAvailable(
            release = release.copy(sha256 = normalizedSha),
            mandatory = mandatory,
        )
    }

    fun verifyFileSha256(
        file: File,
        expectedHex: String,
    ): Boolean {
        val normalized = expectedHex.trim().lowercase()
        if (!HEX_64_REGEX.matches(normalized) || !file.isFile) return false
        val actual = sha256FileHex(file)
        return MessageDigest.isEqual(
            actual.toByteArray(Charsets.US_ASCII),
            normalized.toByteArray(Charsets.US_ASCII),
        )
    }

    fun verifyCertificatePin(
        signerCertSha256List: List<String>,
        pinnedCertSha256: String = PINNED_UPLOAD_CERT_SHA256,
    ): Boolean {
        val normalizedPin = pinnedCertSha256.trim().lowercase()
        if (!HEX_64_REGEX.matches(normalizedPin) || signerCertSha256List.isEmpty()) return false
        val pinBytes = normalizedPin.toByteArray(Charsets.US_ASCII)
        return signerCertSha256List.all { cert ->
            val candidate = cert.trim().lowercase()
            HEX_64_REGEX.matches(candidate) &&
                MessageDigest.isEqual(candidate.toByteArray(Charsets.US_ASCII), pinBytes)
        }
    }

    fun sha256FileHex(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(STREAM_BUFFER_BYTES)
        FileInputStream(file).use { input ->
            while (true) {
                val read = input.read(buffer)
                if (read <= 0) break
                digest.update(buffer, 0, read)
            }
        }
        return toLowerHex(digest.digest())
    }

    fun sha256BytesHex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        return toLowerHex(digest)
    }

    private fun isMandatoryFloor(
        currentVersionName: String?,
        minVersion: String?,
    ): Boolean {
        val installed = currentVersionName?.takeIf { it.isNotBlank() } ?: return false
        val floor = minVersion?.takeIf { it.isNotBlank() && it != "0.0.0" } ?: return false
        val order = Versions.compare(installed, floor) ?: return false
        return order < 0
    }

    private fun toLowerHex(bytes: ByteArray): String =
        buildString(bytes.size * 2) {
            for (b in bytes) {
                val v = b.toInt() and 0xFF
                append(HEX_DIGITS[v ushr 4])
                append(HEX_DIGITS[v and 0x0F])
            }
        }

    private const val HEX_DIGITS = "0123456789abcdef"
}

class NightlyUpdater(
    private val cacheDir: File,
    private val certificateReader: ApkCertificateReader,
    private val httpClient: OkHttpClient = defaultHttpClient(),
    private val manifestUrl: String = DEFAULT_MANIFEST_URL,
    private val pinnedCertSha256: String = NightlyVerifier.PINNED_UPLOAD_CERT_SHA256,
    private val currentVersionCode: () -> Int = { AppConfig.versionCode },
    private val currentVersionName: () -> String = { AppConfig.versionName },
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private val updatesDir: File get() = File(cacheDir, "updates")

    suspend fun check(): CandidateDecision =
        withContext(ioDispatcher) {
            val request = Request.Builder().url(manifestUrl).get().build()
            val body =
                httpClient.newCall(request).execute().use { response ->
                    if (!response.isSuccessful) {
                        error("Update server answered HTTP ${response.code}")
                    }
                    response.body?.string() ?: error("Empty update metadata response")
                }
            val release = WireJson.decodeFromString<NightlyRelease>(body)
            NightlyVerifier.evaluateCandidate(
                release = release,
                currentVersionCode = currentVersionCode(),
                currentVersionName = currentVersionName(),
            )
        }

    suspend fun downloadAndVerify(
        release: NightlyRelease,
        onProgress: (bytesRead: Long, totalBytes: Long) -> Unit = { _, _ -> },
    ): File =
        withContext(ioDispatcher) {
            val decision =
                NightlyVerifier.evaluateCandidate(
                    release = release,
                    currentVersionCode = currentVersionCode(),
                    currentVersionName = currentVersionName(),
                )
            if (decision !is CandidateDecision.UpdateAvailable) {
                throw NightlyVerificationException("Refused update candidate for ${release.version}.")
            }
            updatesDir.mkdirs()
            val targetFile = File(updatesDir, "sikemux-${release.versionCode}.apk")
            if (targetFile.exists() && isVerifiedApk(targetFile, release.sha256)) {
                return@withContext targetFile
            }
            val partFile = File(updatesDir, "sikemux-${release.versionCode}.apk.part")
            partFile.delete()
            try {
                streamDownload(release, partFile, onProgress)
                verifyDownloadedApk(partFile, release.sha256)
                if (targetFile.exists()) targetFile.delete()
                check(partFile.renameTo(targetFile)) { "Could not stage verified APK." }
                pruneOldApks(keep = targetFile)
                targetFile
            } catch (cancelled: CancellationException) {
                partFile.delete()
                throw cancelled
            } catch (error: Throwable) {
                partFile.delete()
                targetFile.delete()
                throw error
            }
        }

    fun cleanupCache() {
        updatesDir.listFiles()?.forEach { it.delete() }
    }

    private fun streamDownload(
        release: NightlyRelease,
        destination: File,
        onProgress: (bytesRead: Long, totalBytes: Long) -> Unit,
    ) {
        val request = Request.Builder().url(release.apkUrl).get().build()
        httpClient.newCall(request).execute().use { response ->
            if (!response.isSuccessful) {
                error("Could not download update (HTTP ${response.code}).")
            }
            val body = response.body ?: error("Empty APK response body.")
            val total = body.contentLength().takeIf { it > 0L } ?: release.sizeBytes
            body.byteStream().use { input ->
                FileOutputStream(destination).use { output ->
                    copyStreamWithProgress(input, output, total, onProgress)
                }
            }
        }
    }

    private fun copyStreamWithProgress(
        input: java.io.InputStream,
        output: FileOutputStream,
        totalBytes: Long,
        onProgress: (bytesRead: Long, totalBytes: Long) -> Unit,
    ) {
        val buffer = ByteArray(DOWNLOAD_BUFFER_BYTES)
        var downloaded = 0L
        while (true) {
            val count = input.read(buffer)
            if (count <= 0) break
            output.write(buffer, 0, count)
            downloaded += count
            onProgress(downloaded, totalBytes)
        }
        output.flush()
    }

    private fun verifyDownloadedApk(
        apkFile: File,
        expectedSha256: String,
    ) {
        if (!NightlyVerifier.verifyFileSha256(apkFile, expectedSha256)) {
            apkFile.delete()
            throw NightlyVerificationException("Downloaded update failed SHA-256 verification.")
        }
        val signers = certificateReader.readSignerSha256HexList(apkFile)
        if (!NightlyVerifier.verifyCertificatePin(signers, pinnedCertSha256)) {
            apkFile.delete()
            throw NightlyVerificationException("Downloaded update failed signing certificate pin verification.")
        }
    }

    private fun isVerifiedApk(
        apkFile: File,
        expectedSha256: String,
    ): Boolean =
        NightlyVerifier.verifyFileSha256(apkFile, expectedSha256) &&
            NightlyVerifier.verifyCertificatePin(
                certificateReader.readSignerSha256HexList(apkFile),
                pinnedCertSha256,
            )

    private fun pruneOldApks(keep: File) {
        updatesDir.listFiles()?.forEach { file ->
            if (file.absolutePath != keep.absolutePath) {
                file.delete()
            }
        }
    }

    companion object {
        const val DEFAULT_MANIFEST_URL =
            "https://github.com/nodelike/sikemux/releases/download/nightly/nightly-android.json"
        private const val DOWNLOAD_BUFFER_BYTES = 32 * 1024

        private fun defaultHttpClient(): OkHttpClient =
            OkHttpClient.Builder()
                .connectTimeout(15, TimeUnit.SECONDS)
                .readTimeout(60, TimeUnit.SECONDS)
                .followRedirects(true)
                .followSslRedirects(true)
                .build()
    }
}
