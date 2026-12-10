package com.nodelike.sikemux.core

import android.util.Base64
import android.util.LruCache
import androidx.compose.runtime.Stable
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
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
    private val pagePictureInflight = HashMap<String, Deferred<PagePictureFetch>>()
    private val pagePictureFailedAt = HashMap<String, Long>()
    private val noPagePicture = HashSet<String>()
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
    ): File? =
        fetchOnce(core, path, savedFile(core, path)) { conn, target ->
            conn.callToFile(
                spec = PhoneCall.ChatFile,
                params = ChatFileParams(path = path),
                field = "data",
                destination = target,
            )
        }

    suspend fun readImage(
        core: String,
        path: String,
        maxDimensionPx: Int = DEFAULT_MAX_IMAGE_PX,
    ): ImageBitmap? = decodeOnce("$core|$path|$maxDimensionPx", maxDimensionPx) { read(core, path) }

    fun cachedPicture(
        core: String,
        picture: HostPicture,
        maxEdgePx: Int,
    ): ImageBitmap? = memoryImages.get(pictureMemKey(core, picture, maxEdgePx))

    suspend fun readPicture(
        core: String,
        picture: HostPicture,
        maxEdgePx: Int,
    ): ImageBitmap? =
        decodeOnce(pictureMemKey(core, picture, maxEdgePx), maxEdgePx) {
            when (picture) {
                is HostPicture.OnHost -> {
                    val key = "${picture.path}@$maxEdgePx"
                    fetchOnce(core, key, savedFile(core, key)) { conn, target ->
                        val params = ChatFileParams(path = picture.path, maxEdge = maxEdgePx.toLong())
                        conn.callToFile(
                            spec = PhoneCall.ChatFile,
                            params = params,
                            field = "data",
                            destination = target,
                        )
                    }
                }
                is HostPicture.OnWeb ->
                    fetchOnce(core, picture.url, savedFile(core, picture.url)) { conn, target ->
                        val answer = conn.call(PhoneCall.RemoteImage, ImageParams(url = picture.url))
                        target.writeBytes(Base64.decode(answer.data, Base64.DEFAULT))
                    }
            }
        }

    private suspend fun decodeOnce(
        memKey: String,
        maxDimensionPx: Int,
        file: suspend () -> File?,
    ): ImageBitmap? {
        memoryImages.get(memKey)?.let { return it }
        val found = file() ?: return null
        val decoded = ImageDecoders.decodeFile(found, maxDimensionPx = maxDimensionPx, ioDispatcher = ioDispatcher)
        if (decoded != null) memoryImages.put(memKey, decoded)
        return decoded
    }

    private suspend fun fetchOnce(
        core: String,
        name: String,
        target: File,
        fetch: suspend (ConnectionInterface, File) -> Unit,
    ): File? {
        if (target.exists() && target.length() > 0L) {
            runCatching { target.setLastModified(clockMs()) }
            return target
        }
        val key = "$core/$name"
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
                            fetch(conn, target)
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

    fun cachedPagePicture(
        core: String,
        pageId: String,
        maxDimensionPx: Int = DEFAULT_PAGE_PICTURE_PX,
    ): ImageBitmap? = memoryImages.get(pagePictureMemKey(core, pageId, maxDimensionPx))

    suspend fun readPagePicture(
        core: String,
        pageId: String,
        maxDimensionPx: Int = DEFAULT_PAGE_PICTURE_PX,
    ): ImageBitmap? =
        decodeOnce(pagePictureMemKey(core, pageId, maxDimensionPx), maxDimensionPx) {
            readPagePictureFile(core, pageId)
        }

    private suspend fun readPagePictureFile(
        core: String,
        pageId: String,
    ): File? {
        val target = pagePictureFile(core, pageId)
        if (target.exists() && target.length() > 0L) {
            runCatching { target.setLastModified(clockMs()) }
            return target
        }
        val key = "$core/$pageId"
        val job = startPagePictureFetch(core, pageId, key, target) ?: return null
        val result = job.await()
        mutex.withLock {
            pagePictureInflight.remove(key)
            when (result) {
                is PagePictureFetch.Saved -> {
                    pagePictureFailedAt.remove(key)
                    noPagePicture.remove(key)
                }
                PagePictureFetch.Missing -> {
                    pagePictureFailedAt.remove(key)
                    noPagePicture.add(key)
                }
                PagePictureFetch.Failed -> pagePictureFailedAt[key] = clockMs()
            }
        }
        return (result as? PagePictureFetch.Saved)?.file
    }

    private suspend fun startPagePictureFetch(
        core: String,
        pageId: String,
        key: String,
        target: File,
    ): Deferred<PagePictureFetch>? =
        mutex.withLock {
            if (key in noPagePicture) return null
            val lastFail = pagePictureFailedAt[key]
            if (lastFail != null && clockMs() - lastFail < RETRY_AFTER_MS) return null
            pagePictureInflight[key]?.let { return@withLock it }
            val conn = hub.live(core).connection ?: return null
            val created =
                scope.async(ioDispatcher) {
                    fetchPagePictureBytes(conn, pageId, target)
                }
            pagePictureInflight[key] = created
            created
        }

    private suspend fun fetchPagePictureBytes(
        conn: ConnectionInterface,
        pageId: String,
        target: File,
    ): PagePictureFetch {
        return try {
            val doc =
                conn.call(
                    PhoneCall.Page,
                    PageParams(id = pageId, skipHtml = true, skipPicture = false),
                    PAGE_PICTURE_TIMEOUT_MS,
                )
            val encoded = doc.picture?.takeIf { it.isNotBlank() } ?: return PagePictureFetch.Missing
            val bytes = Base64.decode(encoded, Base64.DEFAULT)
            if (bytes.isEmpty()) return PagePictureFetch.Missing
            target.parentFile?.mkdirs()
            target.writeBytes(bytes)
            evictDiskToCap()
            PagePictureFetch.Saved(target)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            target.delete()
            PagePictureFetch.Failed
        }
    }

    suspend fun forgetHost(core: String) {
        withContext(ioDispatcher) {
            mutex.withLock {
                failedAt.keys.removeAll { it.startsWith("$core/") }
                pagePictureFailedAt.keys.removeAll { it.startsWith("$core/") }
                noPagePicture.removeAll { it.startsWith("$core/") }
            }
            val prefix = "$core|"
            memoryImages.snapshot().keys.filter { it.startsWith(prefix) }.forEach { memoryImages.remove(it) }
            File(cacheRoot, "chat-files/${core.take(16)}").deleteRecursively()
            File(cacheRoot, "page-pictures/${core.take(16)}").deleteRecursively()
        }
    }

    fun trimMemory() {
        memoryImages.evictAll()
    }

    private fun pictureMemKey(
        core: String,
        picture: HostPicture,
        maxEdgePx: Int,
    ): String =
        when (picture) {
            is HostPicture.OnHost -> "$core|thumb|${picture.path}|$maxEdgePx"
            is HostPicture.OnWeb -> "$core|web|${picture.url}|$maxEdgePx"
        }

    private fun pagePictureMemKey(
        core: String,
        pageId: String,
        maxDimensionPx: Int,
    ): String = "$core|page-picture|$pageId|$maxDimensionPx"

    private fun pagePictureFile(
        core: String,
        pageId: String,
    ): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(pageId.toByteArray(Charsets.UTF_8))
        val name = digest.take(12).joinToString("") { "%02x".format(it) }
        return File(cacheRoot, "page-pictures/${core.take(16)}/$name.jpg")
    }

    private fun savedFile(
        core: String,
        path: String,
    ): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(path.toByteArray(Charsets.UTF_8))
        val folder = digest.take(8).joinToString("") { "%02x".format(it) }
        val fileName = path.substringAfterLast('/').substringBefore('?').take(80).ifEmpty { "image.png" }
        return File(cacheRoot, "chat-files/${core.take(16)}/$folder/$fileName")
    }

    private fun evictDiskToCap() {
        val files =
            listOf(File(cacheRoot, "chat-files"), File(cacheRoot, "page-pictures"))
                .filter { it.exists() }
                .flatMap { it.walkTopDown().filter { file -> file.isFile }.toList() }
                .sortedBy { it.lastModified() }
        var total = files.sumOf { it.length() }
        if (total <= maxDiskBytes) return
        for (file in files) {
            if (total <= maxDiskBytes) break
            val size = file.length()
            if (file.delete()) total -= size
        }
    }

    private sealed interface PagePictureFetch {
        data class Saved(val file: File) : PagePictureFetch

        data object Missing : PagePictureFetch

        data object Failed : PagePictureFetch
    }

    companion object {
        private const val RETRY_AFTER_MS = 60_000L
        private const val PAGE_PICTURE_TIMEOUT_MS = 15_000L
        private const val MAX_MEMORY_CACHE_KIB = 16 * 1024
        private const val MIN_MEMORY_CACHE_KIB = 2 * 1024
        private const val DEFAULT_MAX_IMAGE_PX = 1_600
        private const val DEFAULT_PAGE_PICTURE_PX = 480
        private const val DEFAULT_MAX_DISK_BYTES = 32L * 1024L * 1024L

        private fun computeMemoryCacheKib(): Int {
            val heapShare = (Runtime.getRuntime().maxMemory() / 1024L / 12L).toInt()
            return min(MAX_MEMORY_CACHE_KIB, max(MIN_MEMORY_CACHE_KIB, heapShare))
        }
    }
}

/** A picture a reply's markdown shows: a file on the host, or a page on the web the host fetches. */
sealed interface HostPicture {
    data class OnHost(val path: String) : HostPicture

    data class OnWeb(val url: String) : HostPicture
}
