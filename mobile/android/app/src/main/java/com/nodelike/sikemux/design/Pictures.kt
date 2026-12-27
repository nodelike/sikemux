package com.nodelike.sikemux.design

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Base64
import android.util.Log
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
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
import android.graphics.Color as AndroidColor

private const val PICTURE_CACHE_LIMIT = 16
private const val PICTURE_CONNECT_TIMEOUT_MS = 8_000
private const val PICTURE_READ_TIMEOUT_MS = 8_000
private const val PICTURE_MAX_BYTES = 2 * 1024 * 1024

private const val CLEAR_ALPHA = 127
private const val CLEAR_SHARE = 20
private const val NEAR_WHITE = 200

/** [pale] is mostly near-white over nothing, so a light theme's surface would swallow it. */
@Immutable
class Picture(val image: ImageBitmap, val pale: Boolean)

private fun Bitmap.asPicture() = Picture(asImageBitmap(), isPale())

/** The Mac's rule: over a twentieth as much clear as drawn, and over half of what is drawn near-white. */
fun Bitmap.isPale(): Boolean {
    val pixels = IntArray(width * height)
    getPixels(pixels, 0, width, 0, 0, width, height)
    var seen = 0
    var white = 0
    for (pixel in pixels) {
        if (AndroidColor.alpha(pixel) <= CLEAR_ALPHA) continue
        seen++
        if (minOf(AndroidColor.red(pixel), AndroidColor.green(pixel), AndroidColor.blue(pixel)) >= NEAR_WHITE) white++
    }
    return (pixels.size - seen) * CLEAR_SHARE > seen && white * 2 > seen
}

private object PictureCache {
    private val memory =
        object : LinkedHashMap<String, Picture>(PICTURE_CACHE_LIMIT, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Picture>): Boolean =
                size > PICTURE_CACHE_LIMIT
        }

    fun peek(key: String): Picture? = synchronized(memory) { memory[key] }

    fun put(
        key: String,
        picture: Picture,
    ) {
        synchronized(memory) { memory[key] = picture }
    }

    suspend fun load(
        context: Context,
        url: String,
        pixels: Int,
    ): Picture? {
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
            val picture = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asPicture() ?: return@withContext null
            runCatching {
                file.parentFile?.mkdirs()
                file.writeBytes(bytes)
            }
            put(sizedUrl, picture)
            picture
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

    private suspend fun decodeInline(uri: String): Picture? =
        withContext(Dispatchers.Default) {
            runCatching {
                val bytes = Base64.decode(uri.substringAfter(";base64,"), Base64.DEFAULT)
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asPicture()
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

    private fun decodeFile(file: File): Picture? {
        if (!file.isFile || file.length() <= 0L) return null
        return runCatching { BitmapFactory.decodeFile(file.absolutePath)?.asPicture() }.getOrNull()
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
): Picture? {
    val context = LocalContext.current
    val pixels = with(LocalDensity.current) { size.toPx().roundToInt().coerceAtLeast(32) }
    val sizedKey = remember(url, pixels) { url?.let { PictureCache.sizedUrl(it, pixels) } }
    var picture by remember(sizedKey) { mutableStateOf(sizedKey?.let(PictureCache::peek)) }

    LaunchedEffect(url, pixels) {
        if (url.isNullOrBlank()) {
            picture = null
            return@LaunchedEffect
        }
        val loaded = PictureCache.load(context, url, pixels)
        if (loaded != null) picture = loaded
    }
    return picture
}
