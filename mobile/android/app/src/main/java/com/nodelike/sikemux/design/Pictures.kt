package com.nodelike.sikemux.design

import android.content.Context
import android.graphics.BitmapFactory
import android.util.Base64
import android.util.Log
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import kotlin.math.roundToInt

private const val PICTURE_CACHE_LIMIT = 16
private const val PICTURE_CONNECT_TIMEOUT_MS = 8_000
private const val PICTURE_READ_TIMEOUT_MS = 8_000
private const val PICTURE_MAX_BYTES = 2 * 1024 * 1024

private object PictureCache {
    private val memory =
        object : LinkedHashMap<String, ImageBitmap>(PICTURE_CACHE_LIMIT, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ImageBitmap>): Boolean =
                size > PICTURE_CACHE_LIMIT
        }

    fun peek(key: String): ImageBitmap? = synchronized(memory) { memory[key] }

    fun put(
        key: String,
        bitmap: ImageBitmap,
    ) {
        synchronized(memory) { memory[key] = bitmap }
    }

    suspend fun load(
        context: Context,
        url: String,
        pixels: Int,
    ): ImageBitmap? {
        val sizedUrl = sizedUrl(url, pixels)
        peek(sizedUrl)?.let { return it }
        if (url.startsWith("data:")) return decodeInline(url)?.also { put(url, it) }
        return withContext(Dispatchers.IO) {
            val file = cacheFile(context, sizedUrl)
            decodeFile(file)?.let {
                put(sizedUrl, it)
                return@withContext it
            }
            val bytes = fetchBytes(sizedUrl) ?: return@withContext null
            val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() ?: return@withContext null
            runCatching {
                file.parentFile?.mkdirs()
                file.writeBytes(bytes)
            }
            put(sizedUrl, bitmap)
            bitmap
        }
    }

    fun sizedUrl(
        url: String,
        pixels: Int,
    ): String {
        if (!url.contains("img.clerk.com")) return url
        val sep = if ('?' in url) '&' else '?'
        return "$url${sep}width=$pixels&height=$pixels&fit=scale-down&quality=100"
    }

    private suspend fun decodeInline(uri: String): ImageBitmap? =
        withContext(Dispatchers.Default) {
            runCatching {
                val bytes = Base64.decode(uri.substringAfter(";base64,"), Base64.DEFAULT)
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
            }.getOrNull()
        }

    private fun cacheFile(
        context: Context,
        key: String,
    ): File {
        val hash =
            MessageDigest
                .getInstance("SHA-256")
                .digest(key.toByteArray())
                .joinToString("") { "%02x".format(it) }
                .take(32)
        return File(File(context.cacheDir, "avatars"), "$hash.img")
    }

    private fun decodeFile(file: File): ImageBitmap? {
        if (!file.isFile || file.length() <= 0L) return null
        return runCatching { BitmapFactory.decodeFile(file.absolutePath)?.asImageBitmap() }.getOrNull()
    }

    private fun fetchBytes(rawUrl: String): ByteArray? {
        val conn =
            runCatching { URL(rawUrl).openConnection() as? HttpURLConnection }.getOrNull() ?: return null
        return try {
            conn.connectTimeout = PICTURE_CONNECT_TIMEOUT_MS
            conn.readTimeout = PICTURE_READ_TIMEOUT_MS
            conn.instanceFollowRedirects = true
            if (conn.responseCode !in 200..299) {
                null
            } else {
                conn.inputStream.use { stream ->
                    val bytes = stream.readBytes()
                    bytes.takeIf { it.isNotEmpty() && it.size <= PICTURE_MAX_BYTES }
                }
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: IOException) {
            Log.d("Pictures", "picture fetch failed: ${error.javaClass.simpleName}")
            null
        } finally {
            conn.disconnect()
        }
    }
}

/** The picture at a web address or inside a `data:` URI, or null until it is read. */
@Composable
internal fun rememberPicture(
    url: String?,
    size: Dp,
): ImageBitmap? {
    val context = LocalContext.current
    val pixels = with(LocalDensity.current) { size.toPx().roundToInt().coerceAtLeast(32) }
    val sizedKey = remember(url, pixels) { url?.let { PictureCache.sizedUrl(it, pixels) } }
    var bitmap by remember(sizedKey) { mutableStateOf(sizedKey?.let(PictureCache::peek)) }

    LaunchedEffect(url, pixels) {
        if (url.isNullOrBlank()) {
            bitmap = null
            return@LaunchedEffect
        }
        val loaded = PictureCache.load(context, url, pixels)
        if (loaded != null) bitmap = loaded
    }
    return bitmap
}
