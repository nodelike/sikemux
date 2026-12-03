package com.nodelike.sikemux.updates

import androidx.compose.runtime.Immutable
import kotlinx.serialization.Serializable
import java.util.Locale

@Immutable
enum class UpdateChannel {
    Nightly,
    Stable,
}

@Immutable
enum class UpdateChannelSource {
    PlayStore,
    Direct,
}

@Immutable
@Serializable
data class DirectRelease(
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

    data class Checking(
        val userInitiated: Boolean = false,
    ) : UpdateState

    data class UpToDate(
        val checkedAtMs: Long,
    ) : UpdateState

    data class Available(
        val version: String,
        val versionCode: Int,
        val notes: String,
        val source: UpdateChannelSource,
        val mandatory: Boolean,
        val sizeBytes: Long = 0L,
        val release: DirectRelease? = null,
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
        val versionCode: Int,
        val source: UpdateChannelSource,
        val apkPath: String? = null,
    ) : UpdateState

    data class Installing(
        val version: String,
        val source: UpdateChannelSource,
    ) : UpdateState

    data class NeedsInstallPermission(
        val version: String,
        val versionCode: Int,
        val apkPath: String,
    ) : UpdateState

    data class Error(
        val message: String,
        val retryable: Boolean = true,
        val userVisibleOnHome: Boolean = false,
    ) : UpdateState
}

fun resolveUpdateChannel(
    channel: String,
    versionName: String,
): UpdateChannel =
    when (channel.trim().lowercase(Locale.US)) {
        "nightly" -> UpdateChannel.Nightly
        "stable" -> UpdateChannel.Stable
        else -> if ("-nightly." in versionName) UpdateChannel.Nightly else UpdateChannel.Stable
    }

fun formatUpdateBytesMb(bytes: Long): String {
    if (bytes <= 0L) return ""
    val mb = bytes.toDouble() / (1024.0 * 1024.0)
    return String.format(Locale.US, "%.1f MB", mb)
}
