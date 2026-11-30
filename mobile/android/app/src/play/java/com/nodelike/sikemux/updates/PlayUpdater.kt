package com.nodelike.sikemux.updates

import android.app.Activity
import android.content.Context
import android.os.Build
import com.google.android.play.core.appupdate.AppUpdateInfo
import com.google.android.play.core.appupdate.AppUpdateManager
import com.google.android.play.core.appupdate.AppUpdateManagerFactory
import com.google.android.play.core.appupdate.AppUpdateOptions
import com.google.android.play.core.install.InstallStateUpdatedListener
import com.google.android.play.core.install.model.AppUpdateType
import com.google.android.play.core.install.model.InstallStatus
import com.google.android.play.core.install.model.UpdateAvailability
import com.nodelike.sikemux.core.Versions
import kotlinx.coroutines.suspendCancellableCoroutine
import java.io.Closeable
import kotlin.coroutines.resume

data class PlayCheckResult(
    val available: Boolean,
    val downloaded: Boolean,
    val versionCode: Int,
    val versionLabel: String,
    val updateInfo: AppUpdateInfo?,
)

class PlayUpdater(
    context: Context,
    private val onState: (UpdateState) -> Unit = {},
) : Closeable {
    private val appContext = context.applicationContext
    private val installedFromPlay: Boolean = isPlayStoreInstall(appContext)
    private val manager: AppUpdateManager? =
        if (installedFromPlay) {
            runCatching { AppUpdateManagerFactory.create(appContext) }.getOrNull()
        } else {
            null
        }

    private var listenerRegistered = false
    private var latestInfo: AppUpdateInfo? = null

    private val installListener =
        InstallStateUpdatedListener { state ->
            val code = latestInfo?.availableVersionCode() ?: 0
            val label = formatPlayVersion(code)
            when (state.installStatus()) {
                InstallStatus.DOWNLOADING -> {
                    val read = state.bytesDownloaded()
                    val total = state.totalBytesToDownload().coerceAtLeast(1L)
                    val progress = (read.toFloat() / total.toFloat()).coerceIn(0f, 1f)
                    onState(
                        UpdateState.Downloading(
                            progress = progress,
                            bytesRead = read,
                            totalBytes = total,
                            version = label,
                            source = UpdateChannelSource.PlayStore,
                        ),
                    )
                }
                InstallStatus.DOWNLOADED -> {
                    onState(
                        UpdateState.ReadyToInstall(
                            version = label,
                            versionCode = code,
                            source = UpdateChannelSource.PlayStore,
                        ),
                    )
                }
                InstallStatus.INSTALLED -> {
                    onState(UpdateState.Idle)
                }
                InstallStatus.FAILED -> {
                    onState(
                        UpdateState.Error(
                            message = "Play Store update download failed.",
                            retryable = true,
                            userVisibleOnHome = true,
                        ),
                    )
                }
                InstallStatus.CANCELED -> {
                    onState(UpdateState.Idle)
                }
                else -> Unit
            }
        }

    val isAvailable: Boolean get() = manager != null

    suspend fun check(): PlayCheckResult? {
        val updateManager = manager ?: return null
        ensureListener(updateManager)
        val info = awaitAppUpdateInfo(updateManager) ?: return null
        latestInfo = info
        val downloaded = info.installStatus() == InstallStatus.DOWNLOADED
        val available = info.updateAvailability() == UpdateAvailability.UPDATE_AVAILABLE
        val code = info.availableVersionCode()
        return PlayCheckResult(
            available = available,
            downloaded = downloaded,
            versionCode = code,
            versionLabel = formatPlayVersion(code),
            updateInfo = info,
        )
    }

    fun startUpdateFlow(
        activity: Activity,
        mandatory: Boolean,
        requestCode: Int = DEFAULT_PLAY_REQUEST_CODE,
    ): Boolean {
        val updateManager = manager ?: return false
        val info = latestInfo ?: return false
        val preferred = if (mandatory) AppUpdateType.IMMEDIATE else AppUpdateType.FLEXIBLE
        val type =
            when {
                info.isUpdateTypeAllowed(preferred) -> preferred
                info.isUpdateTypeAllowed(AppUpdateType.FLEXIBLE) -> AppUpdateType.FLEXIBLE
                else -> return false
            }
        return runCatching {
            val options = AppUpdateOptions.newBuilder(type).build()
            updateManager.startUpdateFlowForResult(info, activity, options, requestCode)
        }.getOrDefault(false)
    }

    fun completeFlexibleUpdate(): Boolean {
        val updateManager = manager ?: return false
        return runCatching {
            updateManager.completeUpdate()
            true
        }.getOrDefault(false)
    }

    override fun close() {
        val updateManager = manager ?: return
        if (listenerRegistered) {
            listenerRegistered = false
            runCatching { updateManager.unregisterListener(installListener) }
        }
    }

    private fun ensureListener(updateManager: AppUpdateManager) {
        if (listenerRegistered) return
        listenerRegistered = true
        runCatching { updateManager.registerListener(installListener) }
    }

    private suspend fun awaitAppUpdateInfo(updateManager: AppUpdateManager): AppUpdateInfo? =
        suspendCancellableCoroutine { cont ->
            updateManager.appUpdateInfo
                .addOnSuccessListener { info ->
                    if (cont.isActive) cont.resume(info)
                }
                .addOnFailureListener {
                    if (cont.isActive) cont.resume(null)
                }
        }

    companion object {
        const val PLAY_STORE_PACKAGE = "com.android.vending"
        const val DEFAULT_PLAY_REQUEST_CODE = 4_207

        fun formatPlayVersion(versionCode: Int): String =
            Versions.fromVersionCode(versionCode) ?: versionCode.takeIf { it > 0 }?.toString().orEmpty()

        @Suppress("DEPRECATION")
        fun isPlayStoreInstall(context: Context): Boolean {
            val installer =
                runCatching {
                    val pm = context.packageManager
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        pm.getInstallSourceInfo(context.packageName).installingPackageName
                    } else {
                        pm.getInstallerPackageName(context.packageName)
                    }
                }.getOrNull()
            return installer == PLAY_STORE_PACKAGE
        }
    }
}
