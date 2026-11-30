package com.nodelike.sikemux.updates

import android.app.Activity
import android.content.Context
import android.content.Intent
import java.io.Closeable

sealed interface InstallEvent {
    data class ConfirmIntent(
        val intent: Intent,
    ) : InstallEvent

    data object Succeeded : InstallEvent

    data object Aborted : InstallEvent

    data class Failed(
        val message: String,
    ) : InstallEvent
}

interface UpdateBackend : Closeable {
    val source: UpdateChannelSource
    val isSupported: Boolean

    fun cleanupOnStart() = Unit

    fun canRequestPackageInstalls(): Boolean = false

    fun unknownSourcesIntent(): Intent? = null

    suspend fun check(
        forcedFloor: Boolean,
        userInitiated: Boolean,
    ): UpdateState

    suspend fun download(
        available: UpdateState.Available,
        activity: Activity?,
        onProgress: (UpdateState.Downloading) -> Unit,
    ): UpdateState

    suspend fun install(ready: UpdateState.ReadyToInstall): UpdateState
}

interface DismissedUpdateStore {
    fun readDismissedVersionCode(): Int

    fun writeDismissedVersionCode(versionCode: Int)
}

class PrefsDismissedUpdateStore(
    context: Context,
) : DismissedUpdateStore {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    override fun readDismissedVersionCode(): Int = prefs.getInt(KEY_DISMISSED_VERSION_CODE, 0)

    override fun writeDismissedVersionCode(versionCode: Int) {
        prefs.edit().putInt(KEY_DISMISSED_VERSION_CODE, versionCode).apply()
    }

    companion object {
        private const val PREFS_NAME = "sikemux_updates"
        private const val KEY_DISMISSED_VERSION_CODE = "dismissed_version_code"
    }
}
