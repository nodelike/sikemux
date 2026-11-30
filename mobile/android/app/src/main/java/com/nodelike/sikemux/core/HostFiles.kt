package com.nodelike.sikemux.core

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Base64
import android.util.LruCache
import androidx.compose.runtime.Stable
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.io.File
import java.security.MessageDigest
import kotlin.math.max
import kotlin.math.min

@Stable
class HostFiles(
    private val cacheRoot: File,
    private val hub: Hub,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val maxDiskBytes: Long = DEFAULT_MAX_DISK_BYTES,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    private val mutex = Mutex()
    private val inflight = HashMap<String, Deferred<File?>>()
    private val failedAt = HashMap<String, Long>()
    private val memoryImages =
        object : LruCache<String, ImageBitmap>(computeMemoryCacheKib()) {
            override fun sizeOf(
                key: String,
                value: ImageBitmap,
            ): Int = max(1, value.asAndroidBitmap().allocationByteCount / 1024)
        }

    suspend fun read(
        core: String,
        path: String,
    ): File? {
        val target = savedFile(core, path)
        if (target.exists() && target.length() > 0L) {
            runCatching { target.setLastModified(clockMs()) }
            return target
        }
        val key = "$core/$path"
        val existing: Deferred<File?> =
            mutex.withLock {
                val lastFail = failedAt[key]
                if (lastFail != null && clockMs() - lastFail < RETRY_AFTER_MS) return null
                inflight[key]?.let { return@withLock it }
                val conn = hub.live(core).connection ?: return null
                val created =
                    scope.async(ioDispatcher) {
                        try {
                            target.parentFile?.mkdirs()
                            conn.callToFile(
                                spec = PhoneCall.ChatFile,
                                params = ChatFileParams(path = path),
                                field = "data",
                                destination = target,
                            )
                            if (target.exists() && target.length() > 0L) {
                                evictDiskToCap()
                                target
                            } else {
                                null
                            }
                        } catch (cancelled: CancellationException) {
                            throw cancelled
                        } catch (_: Exception) {
                            target.delete()
                            null
                        }
                    }
                inflight[key] = created
                created
            }
        val result = existing.await()
        mutex.withLock {
            inflight.remove(key)
            if (result == null) failedAt[key] = clockMs() else failedAt.remove(key)
        }
        return result
    }

    suspend fun readImage(
        core: String,
        path: String,
        maxDimensionPx: Int = DEFAULT_MAX_IMAGE_PX,
    ): ImageBitmap? {
        val memKey = "$core|$path|$maxDimensionPx"
        memoryImages.get(memKey)?.let { return it }
        val file = read(core, path) ?: return null
        val decoded = ImageDecoders.decodeFile(file, maxDimensionPx = maxDimensionPx, ioDispatcher = ioDispatcher)
        if (decoded != null) memoryImages.put(memKey, decoded)
        return decoded
    }

    suspend fun forgetHost(core: String) {
        withContext(ioDispatcher) {
            mutex.withLock {
                failedAt.keys.removeAll { it.startsWith("$core/") }
            }
            val prefix = "$core|"
            memoryImages.snapshot().keys.filter { it.startsWith(prefix) }.forEach { memoryImages.remove(it) }
            File(cacheRoot, "chat-files/${core.take(16)}").deleteRecursively()
        }
    }

    fun trimMemory() {
        memoryImages.evictAll()
    }

    private fun savedFile(
        core: String,
        path: String,
    ): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(path.toByteArray(Charsets.UTF_8))
        val folder = digest.take(8).joinToString("") { "%02x".format(it) }
        val fileName = path.substringAfterLast('/').ifEmpty { "image.png" }
        return File(cacheRoot, "chat-files/${core.take(16)}/$folder/$fileName")
    }

    private fun evictDiskToCap() {
        val root = File(cacheRoot, "chat-files")
        if (!root.exists()) return
        val files = root.walkTopDown().filter { it.isFile }.sortedBy { it.lastModified() }.toList()
        var total = files.sumOf { it.length() }
        if (total <= maxDiskBytes) return
        for (file in files) {
            if (total <= maxDiskBytes) break
            val size = file.length()
            if (file.delete()) total -= size
        }
    }

    companion object {
        private const val RETRY_AFTER_MS = 60_000L
        private const val MAX_MEMORY_CACHE_KIB = 16 * 1024
        private const val MIN_MEMORY_CACHE_KIB = 2 * 1024
        private const val DEFAULT_MAX_IMAGE_PX = 1_600
        private const val DEFAULT_MAX_DISK_BYTES = 32L * 1024L * 1024L

        private fun computeMemoryCacheKib(): Int {
            val heapShare = (Runtime.getRuntime().maxMemory() / 1024L / 12L).toInt()
            return min(MAX_MEMORY_CACHE_KIB, max(MIN_MEMORY_CACHE_KIB, heapShare))
        }
    }
}

object ImageDecoders {
    suspend fun decodeFile(
        file: File,
        maxDimensionPx: Int = 1_600,
        ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    ): ImageBitmap? =
        withContext(ioDispatcher) {
            runCatching { decodeBitmapFromFile(file, maxDimensionPx)?.asImageBitmap() }.getOrNull()
        }

    suspend fun decodeBase64(
        base64: String,
        maxDimensionPx: Int = 1_600,
        ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    ): ImageBitmap? =
        withContext(ioDispatcher) {
            runCatching {
                val bytes = Base64.decode(base64, Base64.DEFAULT)
                decodeBitmapFromBytes(bytes, maxDimensionPx)?.asImageBitmap()
            }.getOrNull()
        }

    private fun decodeBitmapFromFile(
        file: File,
        maxDimensionPx: Int,
    ): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.absolutePath, bounds)
        val sample = computeInSampleSize(bounds.outWidth, bounds.outHeight, maxDimensionPx)
        val options = BitmapFactory.Options().apply { inSampleSize = sample }
        return BitmapFactory.decodeFile(file.absolutePath, options)
    }

    private fun decodeBitmapFromBytes(
        bytes: ByteArray,
        maxDimensionPx: Int,
    ): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        val sample = computeInSampleSize(bounds.outWidth, bounds.outHeight, maxDimensionPx)
        val options = BitmapFactory.Options().apply { inSampleSize = sample }
        return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    }

    private fun computeInSampleSize(
        width: Int,
        height: Int,
        maxDim: Int,
    ): Int {
        if (width <= 0 || height <= 0 || maxDim <= 0) return 1
        var sample = 1
        var halfW = width
        var halfH = height
        while (halfW > maxDim || halfH > maxDim) {
            sample *= 2
            halfW /= 2
            halfH /= 2
        }
        return sample
    }
}
