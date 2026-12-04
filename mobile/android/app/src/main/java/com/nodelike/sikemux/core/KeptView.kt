package com.nodelike.sikemux.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import java.io.File
import java.net.URLEncoder
import java.util.concurrent.atomic.AtomicLong

private val tempFileCounter = AtomicLong(0L)

internal fun writeAtomicBytes(
    target: File,
    bytes: ByteArray,
) {
    val parent = target.parentFile
    if (parent != null && !parent.exists()) {
        parent.mkdirs()
    }
    val seq = tempFileCounter.incrementAndGet()
    val tmp = File(parent ?: File("."), ".${target.name}.$seq.tmp")
    try {
        tmp.writeBytes(bytes)
        if (!tmp.renameTo(target)) {
            if (target.exists()) target.delete()
            if (!tmp.renameTo(target)) {
                tmp.copyTo(target, overwrite = true)
                tmp.delete()
            }
        }
    } catch (error: Exception) {
        tmp.delete()
        throw error
    }
}

@Serializable
private data class SwrDiskEnvelope<T>(
    val v: Int = 1,
    val at: Long,
    val data: T,
)

class KeptView(
    cacheRoot: File,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val viewSaveDelayMs: Long = DEFAULT_VIEW_SAVE_DELAY_MS,
    private val swrSaveDelayMs: Long = DEFAULT_SWR_SAVE_DELAY_MS,
    private val maxViewBytes: Long = DEFAULT_MAX_VIEW_BYTES,
    private val maxSwrEntryBytes: Long = DEFAULT_MAX_SWR_ENTRY_BYTES,
    private val maxTotalBytes: Long = DEFAULT_MAX_TOTAL_BYTES,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    private val viewsDir = File(cacheRoot, "views")
    private val swrDir = File(cacheRoot, "swr")

    private val viewMutex = Mutex()
    private val pendingViews = LinkedHashMap<String, PendingView>()
    private val lastWrittenViews = HashMap<String, String>()

    private val swrMutex = Mutex()
    private val pendingSwr = LinkedHashMap<String, PendingSwr>()

    private data class PendingView(
        val view: DeviceView,
        val rawJson: String?,
        val job: Job,
    )

    private data class PendingSwr(
        val payload: ByteArray,
        val maxBytes: Long,
        val job: Job,
    )

    suspend fun loadView(core: String): DeviceView? =
        withContext(ioDispatcher) {
            val file = viewFile(core)
            if (!file.exists()) return@withContext null
            try {
                val text = file.readText(Charsets.UTF_8)
                val decoded = WireJson.decodeFromString<DeviceView>(text)
                viewMutex.withLock { lastWrittenViews[core] = text }
                touchFile(file)
                decoded
            } catch (_: Exception) {
                null
            }
        }

    fun saveView(
        core: String,
        view: DeviceView,
        rawJson: String? = null,
    ) {
        scope.launch(ioDispatcher) {
            viewMutex.withLock {
                val existing = pendingViews[core]
                if (existing != null) {
                    existing.job.cancel()
                }
                val job =
                    scope.launch(ioDispatcher) {
                        if (viewSaveDelayMs > 0) delay(viewSaveDelayMs)
                        val entry = viewMutex.withLock { pendingViews.remove(core) } ?: return@launch
                        writeViewNow(core, entry.view, entry.rawJson)
                    }
                pendingViews[core] = PendingView(view = view, rawJson = rawJson, job = job)
            }
        }
    }

    suspend fun flush() =
        withContext(ioDispatcher) {
            val viewBatch =
                viewMutex.withLock {
                    val copy = pendingViews.toMap()
                    pendingViews.clear()
                    copy
                }
            for ((core, entry) in viewBatch) {
                entry.job.cancel()
                writeViewNow(core, entry.view, entry.rawJson)
            }

            val swrBatch =
                swrMutex.withLock {
                    val copy = pendingSwr.toMap()
                    pendingSwr.clear()
                    copy
                }
            for ((diskKey, entry) in swrBatch) {
                entry.job.cancel()
                writeSwrNow(diskKey, entry.payload, entry.maxBytes)
            }
        }

    suspend fun forgetHost(core: String) =
        withContext(ioDispatcher) {
            viewMutex.withLock {
                pendingViews.remove(core)?.job?.cancel()
                lastWrittenViews.remove(core)
            }
            viewFile(core).delete()
            forgetSwrPrefix("$core:")
        }

    suspend fun <T> loadCached(
        diskKey: String,
        serializer: KSerializer<T>,
    ): T? =
        withContext(ioDispatcher) {
            val pending = swrMutex.withLock { pendingSwr[diskKey]?.payload }
            if (pending != null) {
                return@withContext try {
                    val envelope =
                        WireJson.decodeFromString(
                            SwrDiskEnvelope.serializer(serializer),
                            pending.toString(Charsets.UTF_8),
                        )
                    if (envelope.v == 1) envelope.data else null
                } catch (_: Exception) {
                    null
                }
            }
            val file = swrFile(diskKey)
            if (!file.exists()) return@withContext null
            try {
                val text = file.readText(Charsets.UTF_8)
                val envelope = WireJson.decodeFromString(SwrDiskEnvelope.serializer(serializer), text)
                if (envelope.v != 1) return@withContext null
                touchFile(file)
                envelope.data
            } catch (_: Exception) {
                null
            }
        }

    fun <T> saveCached(
        diskKey: String,
        value: T,
        serializer: KSerializer<T>,
        maxBytes: Long = maxSwrEntryBytes,
    ) {
        scope.launch(ioDispatcher) {
            val payload =
                try {
                    val envelope = SwrDiskEnvelope(v = 1, at = clockMs(), data = value)
                    WireJson.encodeToString(SwrDiskEnvelope.serializer(serializer), envelope)
                        .toByteArray(Charsets.UTF_8)
                } catch (_: Exception) {
                    return@launch
                }
            if (payload.size.toLong() > maxBytes) return@launch
            swrMutex.withLock {
                pendingSwr.remove(diskKey)?.job?.cancel()
                val job =
                    scope.launch(ioDispatcher) {
                        if (swrSaveDelayMs > 0) delay(swrSaveDelayMs)
                        val entry = swrMutex.withLock { pendingSwr.remove(diskKey) } ?: return@launch
                        writeSwrNow(diskKey, entry.payload, entry.maxBytes)
                    }
                pendingSwr[diskKey] = PendingSwr(payload = payload, maxBytes = maxBytes, job = job)
            }
        }
    }

    suspend fun forgetSwrKey(diskKey: String) =
        withContext(ioDispatcher) {
            swrMutex.withLock { pendingSwr.remove(diskKey)?.job?.cancel() }
            swrFile(diskKey).delete()
        }

    suspend fun forgetSwrPrefix(prefix: String) =
        withContext(ioDispatcher) {
            val safePrefix = encodeKeyPrefix(prefix)
            swrMutex.withLock {
                val keys = pendingSwr.keys.filter { it.startsWith(prefix) }
                for (key in keys) {
                    pendingSwr.remove(key)?.job?.cancel()
                }
            }
            swrDir.listFiles()?.forEach { file ->
                if (file.name.contains(safePrefix)) {
                    file.delete()
                }
            }
        }

    suspend fun totalDiskBytes(): Long =
        withContext(ioDispatcher) {
            allCacheFiles().sumOf { it.length() }
        }

    private suspend fun writeViewNow(
        core: String,
        view: DeviceView,
        rawJson: String?,
    ) {
        val text =
            try {
                rawJson ?: WireJson.encodeToString(view)
            } catch (_: Exception) {
                return
            }
        val bytes = text.toByteArray(Charsets.UTF_8)
        if (bytes.size.toLong() > maxViewBytes) return
        val unchanged = viewMutex.withLock { lastWrittenViews[core] == text }
        if (unchanged) return
        try {
            writeAtomicBytes(viewFile(core), bytes)
            viewMutex.withLock { lastWrittenViews[core] = text }
            evictToCap()
        } catch (_: Exception) {
            // Disk SWR persistence is best-effort.
        }
    }

    private fun writeSwrNow(
        diskKey: String,
        bytes: ByteArray,
        maxBytes: Long,
    ) {
        if (bytes.size.toLong() > maxBytes) return
        try {
            writeAtomicBytes(swrFile(diskKey), bytes)
            evictToCap()
        } catch (_: Exception) {
            // Disk SWR persistence is best-effort.
        }
    }

    private fun evictToCap() {
        val files = allCacheFiles().sortedBy { it.lastModified() }
        var total = files.sumOf { it.length() }
        if (total <= maxTotalBytes) return
        for (file in files) {
            if (total <= maxTotalBytes) break
            val size = file.length()
            if (file.delete()) {
                total -= size
            }
        }
    }

    private fun allCacheFiles(): List<File> {
        val result = ArrayList<File>()
        viewsDir.listFiles()?.filterTo(result) { it.isFile && !it.name.endsWith(".tmp") }
        swrDir.listFiles()?.filterTo(result) { it.isFile && !it.name.endsWith(".tmp") }
        return result
    }

    private fun viewFile(core: String): File {
        val safe = URLEncoder.encode(core, "UTF-8")
        return File(viewsDir, "$safe.json")
    }

    private fun swrFile(diskKey: String): File {
        var hash = 5381u
        for (ch in diskKey) {
            hash = (hash * 33u) xor ch.code.toUInt()
        }
        val prefix = encodeKeyPrefix(diskKey.take(48))
        return File(swrDir, "${hash.toString(16)}-$prefix.json")
    }

    private fun encodeKeyPrefix(raw: String): String =
        raw.map { ch ->
            if (ch.isLetterOrDigit() || ch == '-' || ch == '_') ch else '_'
        }.joinToString("")

    private fun touchFile(file: File) {
        runCatching { file.setLastModified(clockMs()) }
    }

    companion object {
        const val DEFAULT_VIEW_SAVE_DELAY_MS = 2_000L
        const val DEFAULT_SWR_SAVE_DELAY_MS = 500L
        const val DEFAULT_MAX_VIEW_BYTES = 4L * 1024L * 1024L
        const val DEFAULT_MAX_SWR_ENTRY_BYTES = 1L * 1024L * 1024L
        const val DEFAULT_MAX_TOTAL_BYTES = 24L * 1024L * 1024L
    }
}
