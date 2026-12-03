package com.nodelike.sikemux.updates

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.io.FileInputStream

internal object ApkInstallEvents {
    @Volatile
    private var handler: ((InstallEvent) -> Boolean)? = null

    fun setHandler(listener: ((InstallEvent) -> Boolean)?) {
        handler = listener
    }

    fun dispatch(event: InstallEvent): Boolean = handler?.invoke(event) ?: false
}

sealed interface ApkInstallResult {
    data object SessionCommitted : ApkInstallResult

    data object FallbackLaunched : ApkInstallResult

    data class NeedsInstallPermission(
        val settingsIntent: Intent,
    ) : ApkInstallResult

    data class Failed(
        val message: String,
    ) : ApkInstallResult
}

class ApkInstaller(
    context: Context,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private val appContext = context.applicationContext

    fun canRequestPackageInstalls(): Boolean = appContext.packageManager.canRequestPackageInstalls()

    fun unknownSourcesIntent(): Intent =
        Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${appContext.packageName}"))
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    suspend fun install(apkFile: File): ApkInstallResult =
        withContext(ioDispatcher) {
            if (!apkFile.isFile) {
                return@withContext ApkInstallResult.Failed("Verified update file is missing.")
            }
            if (!canRequestPackageInstalls()) {
                return@withContext ApkInstallResult.NeedsInstallPermission(unknownSourcesIntent())
            }
            val sessionOutcome = runCatching { installWithPackageInstaller(apkFile) }
            if (sessionOutcome.isSuccess) {
                return@withContext ApkInstallResult.SessionCommitted
            }
            launchFileProviderFallback(apkFile)
        }

    private fun installWithPackageInstaller(apkFile: File) {
        val installer = appContext.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        params.setSize(apkFile.length())
        params.setAppPackageName(appContext.packageName)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        }
        val sessionId = installer.createSession(params)
        var session: PackageInstaller.Session? = null
        try {
            session = installer.openSession(sessionId)
            session.openWrite("sikemux_update.apk", 0L, apkFile.length()).use { out ->
                FileInputStream(apkFile).use { input ->
                    input.copyTo(out, bufferSize = STREAM_BUFFER_BYTES)
                }
                session.fsync(out)
            }
            val intent =
                Intent(appContext, ApkInstallReceiver::class.java)
                    .setAction(ACTION_INSTALL_STATUS)
                    .putExtra(EXTRA_APK_PATH, apkFile.absolutePath)
            val flags =
                PendingIntent.FLAG_UPDATE_CURRENT or
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0
            val pending = PendingIntent.getBroadcast(appContext, sessionId, intent, flags)
            session.commit(pending.intentSender)
        } catch (error: Exception) {
            runCatching { session?.abandon() }
            runCatching { installer.abandonSession(sessionId) }
            throw error
        } finally {
            runCatching { session?.close() }
        }
    }

    private fun launchFileProviderFallback(apkFile: File): ApkInstallResult =
        try {
            val uri = FileProvider.getUriForFile(appContext, "${appContext.packageName}.fileprovider", apkFile)
            val intent =
                Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(uri, APK_MIME_TYPE)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            appContext.startActivity(intent)
            ApkInstallResult.FallbackLaunched
        } catch (error: Exception) {
            ApkInstallResult.Failed(error.message ?: "Could not launch the Android package installer.")
        }

    companion object {
        const val ACTION_INSTALL_STATUS = "com.nodelike.sikemux.updates.INSTALL_STATUS"
        const val EXTRA_APK_PATH = "apk_path"
        private const val APK_MIME_TYPE = "application/vnd.android.package-archive"
        private const val STREAM_BUFFER_BYTES = 32 * 1024
    }
}

class ApkInstallReceiver : BroadcastReceiver() {
    override fun onReceive(
        context: Context,
        intent: Intent,
    ) {
        val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
        when (status) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                val confirm = extractConfirmIntent(intent) ?: return
                val handled = ApkInstallEvents.dispatch(InstallEvent.ConfirmIntent(confirm))
                if (!handled) {
                    confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    runCatching { context.startActivity(confirm) }
                }
            }
            PackageInstaller.STATUS_SUCCESS -> {
                val path = intent.getStringExtra(ApkInstaller.EXTRA_APK_PATH)
                if (!path.isNullOrBlank()) {
                    runCatching { File(path).delete() }
                }
                ApkInstallEvents.dispatch(InstallEvent.Succeeded)
            }
            PackageInstaller.STATUS_FAILURE_ABORTED -> {
                ApkInstallEvents.dispatch(InstallEvent.Aborted)
            }
            else -> {
                val extraMessage = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
                ApkInstallEvents.dispatch(InstallEvent.Failed(describeInstallFailure(status, extraMessage)))
            }
        }
    }

    private fun describeInstallFailure(
        status: Int,
        detail: String?,
    ): String =
        when (status) {
            PackageInstaller.STATUS_FAILURE_CONFLICT ->
                "Uninstall the Google Play version before installing this APK."
            PackageInstaller.STATUS_FAILURE_STORAGE ->
                "Not enough storage space to install the update."
            PackageInstaller.STATUS_FAILURE_INCOMPATIBLE ->
                "This update is not compatible with this device."
            PackageInstaller.STATUS_FAILURE_BLOCKED ->
                "Installation was blocked by Android settings."
            PackageInstaller.STATUS_FAILURE_INVALID ->
                "Update package could not be verified by Android."
            else -> detail?.takeIf { it.isNotBlank() } ?: "Could not install the update."
        }

    @Suppress("DEPRECATION")
    private fun extractConfirmIntent(intent: Intent): Intent? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
        } else {
            intent.getParcelableExtra(Intent.EXTRA_INTENT)
        }
}
