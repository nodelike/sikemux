package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import java.io.File

@Immutable
enum class HostKind {
    Laptop,
    Desktop,
    Mini,
}

@Immutable
@Serializable
data class PairedBackdropImage(
    val id: String,
    val uri: String,
)

@Immutable
@Serializable
data class PairedBackdrop(
    val texture: Boolean = false,
    val image: PairedBackdropImage? = null,
    val look: BackdropLook? = null,
)

@Immutable
@Serializable
data class PairedDevice(
    val core: String,
    val access: DeviceAccess,
    val pairedAt: Long,
    val name: String? = null,
    val model: String? = null,
    val channel: BuildChannel? = null,
    val version: String? = null,
    val project: String? = null,
    val palette: Map<String, String>? = null,
    val backdrop: PairedBackdrop? = null,
    val lastSeen: Long? = null,
    val directAddress: String? = null,
) {
    val displayName: String
        get() = name?.takeIf { it.isNotBlank() } ?: "Host ${core.take(8)}"

    val channelLabel: String?
        get() = channel?.label()

    val kind: HostKind
        get() {
            val hostModel = model ?: return HostKind.Laptop
            return when {
                hostModel.contains("macbook", ignoreCase = true) -> HostKind.Laptop
                hostModel.contains("mini", ignoreCase = true) -> HostKind.Mini
                else -> HostKind.Desktop
            }
        }
}

fun BuildChannel.label(): String? =
    when (this) {
        BuildChannel.DEV -> "Dev"
        BuildChannel.NIGHTLY -> "Nightly"
        BuildChannel.STABLE, BuildChannel.UNKNOWN -> null
    }

class PairedStore(
    private val file: File,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private val mutex = Mutex()
    private var cached: List<PairedDevice>? = null

    @Volatile
    var damaged: Boolean = false
        private set

    suspend fun all(): List<PairedDevice> =
        mutex.withLock {
            loadLocked()
        }

    suspend fun readAgain() {
        mutex.withLock {
            cached = null
            damaged = false
        }
    }

    suspend fun remember(device: PairedDevice) {
        change { existing -> existing.filterNot { it.core == device.core } + device }
    }

    suspend fun update(
        core: String,
        edit: (PairedDevice) -> PairedDevice,
    ) {
        change { devices ->
            devices.map { device -> if (device.core == core) edit(device) else device }
        }
    }

    suspend fun forget(core: String) {
        change { devices -> devices.filterNot { it.core == core } }
    }

    private suspend fun change(edit: (List<PairedDevice>) -> List<PairedDevice>) {
        mutex.withLock {
            val before = loadLocked()
            val after = edit(before)
            if (after == before && file.exists()) return
            withContext(ioDispatcher) {
                try {
                    val encoded = WireJson.encodeToString(after).toByteArray(Charsets.UTF_8)
                    writeAtomicBytes(file, encoded)
                    cached = after
                } catch (_: Exception) {
                    // Preserve prior state if disk write fails.
                }
            }
        }
    }

    private suspend fun loadLocked(): List<PairedDevice> {
        cached?.let { return it }
        val loaded =
            withContext(ioDispatcher) {
                if (!file.exists()) return@withContext emptyList()
                try {
                    WireJson.decodeFromString<List<PairedDevice>>(file.readText(Charsets.UTF_8))
                } catch (_: Exception) {
                    damaged = true
                    quarantineDamagedFile()
                    emptyList()
                }
            }
        cached = loaded
        return loaded
    }

    private fun quarantineDamagedFile() {
        val aside = File(file.parentFile ?: File("."), "paired-devices.damaged.json")
        runCatching {
            if (aside.exists()) aside.delete()
            file.renameTo(aside)
        }
    }
}
