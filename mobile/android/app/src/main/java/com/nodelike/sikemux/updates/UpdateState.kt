package com.nodelike.sikemux.updates

import androidx.compose.runtime.Immutable
import kotlinx.serialization.Serializable

@Immutable
enum class UpdateChannelSource {
    PlayStore,
    NightlyDirect,
}

@Immutable
@Serializable
data class NightlyRelease(
    val version: String,
    val versionCode: Int,
    val commit: String = "",
    val apkUrl: String,
    val sha256: String,
    val sizeBytes: Long = 0L,
    val notes: String = "",
    val minVersion: String? = null,
)

@Immutable
sealed interface UpdateState {
    data object Idle : UpdateState

    data object Checking : UpdateState

    data class Available(
        val version: String,
        val versionCode: Int,
        val notes: String,
        val source: UpdateChannelSource,
        val mandatory: Boolean,
        val release: NightlyRelease? = null,
    ) : UpdateState

    data class Downloading(
        val progress: Float,
        val bytesRead: Long,
        val totalBytes: Long,
        val version: String,
        val source: UpdateChannelSource,
    ) : UpdateState

    data class ReadyToInstall(
        val version: String,
        val source: UpdateChannelSource,
        val apkPath: String? = null,
    ) : UpdateState

    data class Error(
        val message: String,
        val retryable: Boolean = true,
    ) : UpdateState
}
