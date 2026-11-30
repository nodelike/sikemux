package com.nodelike.sikemux.chat.transcript

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.nodelike.sikemux.core.ChatFileParams
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.callToFile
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

class HostFileCache(
    private val cacheRoot: File,
    private val hub: Hub,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    private val mutex = Mutex()
    private val inflight = HashMap<String, Deferred<File?>>()
    private val failedAt = HashMap<String, Long>()

    suspend fun read(
        core: String,
        path: String,
    ): File? {
        val target = savedFile(core, path)
        if (target.exists() && target.length() > 0L) return target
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
                            if (target.exists() && target.length() > 0L) target else null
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

    private fun savedFile(
        core: String,
        path: String,
    ): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(path.toByteArray(Charsets.UTF_8))
        val folder = digest.take(8).joinToString("") { "%02x".format(it) }
        val fileName = path.substringAfterLast('/').ifEmpty { "image.png" }
        return File(cacheRoot, "chat-files/${core.take(16)}/$folder/$fileName")
    }

    companion object {
        private const val RETRY_AFTER_MS = 60_000L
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
