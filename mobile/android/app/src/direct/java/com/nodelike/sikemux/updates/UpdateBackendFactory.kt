package com.nodelike.sikemux.updates

import android.app.Activity
import android.content.Context
import android.content.Intent
import okhttp3.OkHttpClient
import java.io.File

internal fun createUpdateBackend(
    context: Context,
    httpClient: OkHttpClient,
    @Suppress("UNUSED_PARAMETER") onState: (UpdateState) -> Unit,
    onInstallEvent: (InstallEvent) -> Boolean,
): UpdateBackend {
    ApkInstallEvents.setHandler(onInstallEvent)
    return DirectUpdateBackend(
        updater =
            DirectUpdater(
                cacheDir = context.cacheDir,
                certificateReader = AndroidApkCertificateReader(context),
                httpClient = httpClient,
            ),
        installer = ApkInstaller(context),
    )
}

private class DirectUpdateBackend(
    private val updater: DirectUpdater,
    private val installer: ApkInstaller,
    private val clockMs: () -> Long = System::currentTimeMillis,
) : UpdateBackend {
    override val source: UpdateChannelSource = UpdateChannelSource.Direct
    override val isSupported: Boolean = true

    override fun cleanupOnStart() {
        updater.cleanupStaleApks()
    }

    override fun canRequestPackageInstalls(): Boolean = installer.canRequestPackageInstalls()

    override fun unknownSourcesIntent(): Intent = installer.unknownSourcesIntent()

    override suspend fun check(
        forcedFloor: Boolean,
        userInitiated: Boolean,
    ): UpdateState =
        when (val decision = updater.check()) {
            is CandidateDecision.UpdateAvailable ->
                UpdateState.Available(
                    version = decision.release.version,
                    versionCode = decision.release.versionCode,
                    notes = decision.release.notes,
                    source = UpdateChannelSource.Direct,
                    mandatory = decision.mandatory || forcedFloor,
                    sizeBytes = decision.release.sizeBytes,
                    release = decision.release,
                )
            CandidateDecision.UpToDate,
            is CandidateDecision.DowngradeRejected,
            -> if (userInitiated) UpdateState.UpToDate(clockMs()) else UpdateState.Idle
            is CandidateDecision.InvalidMetadata ->
                if (userInitiated) {
                    UpdateState.Error(decision.reason, retryable = true, userVisibleOnHome = false)
                } else {
                    UpdateState.Idle
                }
        }

    override suspend fun download(
        available: UpdateState.Available,
        activity: Activity?,
        onProgress: (UpdateState.Downloading) -> Unit,
    ): UpdateState {
        val release =
            available.release
                ?: return UpdateState.Error("Missing release metadata.", retryable = true, userVisibleOnHome = true)
        val apk =
            updater.downloadAndVerify(release) { read, total ->
                val progress = if (total > 0L) (read.toFloat() / total.toFloat()).coerceIn(0f, 1f) else 0f
                onProgress(
                    UpdateState.Downloading(
                        progress = progress,
                        bytesRead = read,
                        totalBytes = total,
                        version = release.version,
                        source = UpdateChannelSource.Direct,
                    ),
                )
            }
        return UpdateState.ReadyToInstall(
            version = release.version,
            versionCode = release.versionCode,
            source = UpdateChannelSource.Direct,
            apkPath = apk.absolutePath,
        )
    }

    override suspend fun install(ready: UpdateState.ReadyToInstall): UpdateState {
        val path =
            ready.apkPath
                ?: return UpdateState.Error("Update file path is missing.", retryable = true, userVisibleOnHome = true)
        return when (val result = installer.install(File(path))) {
            ApkInstallResult.SessionCommitted ->
                UpdateState.Installing(version = ready.version, source = UpdateChannelSource.Direct)
            ApkInstallResult.FallbackLaunched -> ready
            is ApkInstallResult.NeedsInstallPermission ->
                UpdateState.NeedsInstallPermission(
                    version = ready.version,
                    versionCode = ready.versionCode,
                    apkPath = path,
                )
            is ApkInstallResult.Failed ->
                UpdateState.Error(result.message, retryable = true, userVisibleOnHome = true)
        }
    }

    override fun close() {
        ApkInstallEvents.setHandler(null)
    }
}
