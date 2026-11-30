package com.nodelike.sikemux.updates

import android.app.Activity
import android.content.Context
import okhttp3.OkHttpClient

internal fun createUpdateBackend(
    context: Context,
    @Suppress("UNUSED_PARAMETER") httpClient: OkHttpClient,
    onState: (UpdateState) -> Unit,
    @Suppress("UNUSED_PARAMETER") onInstallEvent: (InstallEvent) -> Boolean,
): UpdateBackend = PlayUpdateBackend(PlayUpdater(context, onState))

private class PlayUpdateBackend(
    private val playUpdater: PlayUpdater,
    private val clockMs: () -> Long = System::currentTimeMillis,
) : UpdateBackend {
    override val source: UpdateChannelSource = UpdateChannelSource.PlayStore
    override val isSupported: Boolean get() = playUpdater.isAvailable

    override suspend fun check(
        forcedFloor: Boolean,
        userInitiated: Boolean,
    ): UpdateState {
        val result = playUpdater.check()
        if (result == null) {
            return if (userInitiated) UpdateState.UpToDate(clockMs()) else UpdateState.Idle
        }
        return when {
            result.downloaded ->
                UpdateState.ReadyToInstall(
                    version = result.versionLabel,
                    versionCode = result.versionCode,
                    source = UpdateChannelSource.PlayStore,
                )
            result.available ->
                UpdateState.Available(
                    version = result.versionLabel,
                    versionCode = result.versionCode,
                    notes = "",
                    source = UpdateChannelSource.PlayStore,
                    mandatory = forcedFloor,
                )
            userInitiated -> UpdateState.UpToDate(clockMs())
            else -> UpdateState.Idle
        }
    }

    override suspend fun download(
        available: UpdateState.Available,
        activity: Activity?,
        onProgress: (UpdateState.Downloading) -> Unit,
    ): UpdateState {
        if (activity == null) return available
        val started = playUpdater.startUpdateFlow(activity, mandatory = available.mandatory)
        return if (started) {
            available
        } else {
            UpdateState.Error("Could not start Google Play update.", retryable = true, userVisibleOnHome = true)
        }
    }

    override suspend fun install(ready: UpdateState.ReadyToInstall): UpdateState =
        if (playUpdater.completeFlexibleUpdate()) {
            UpdateState.Installing(version = ready.version, source = UpdateChannelSource.PlayStore)
        } else {
            UpdateState.Error("Could not finish Google Play update.", retryable = true, userVisibleOnHome = true)
        }

    override fun close() {
        playUpdater.close()
    }
}
