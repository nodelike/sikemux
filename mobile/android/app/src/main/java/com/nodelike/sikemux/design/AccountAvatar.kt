package com.nodelike.sikemux.design

import android.content.Context
import android.graphics.BitmapFactory
import android.util.Log
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import kotlin.math.roundToInt

private const val AVATAR_CACHE_LIMIT = 16
private const val AVATAR_CONNECT_TIMEOUT_MS = 8_000
private const val AVATAR_READ_TIMEOUT_MS = 8_000
private const val AVATAR_MAX_BYTES = 2 * 1024 * 1024

private object AvatarImageCache {
    private val memory =
        object : LinkedHashMap<String, ImageBitmap>(AVATAR_CACHE_LIMIT, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ImageBitmap>): Boolean =
                size > AVATAR_CACHE_LIMIT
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
            conn.connectTimeout = AVATAR_CONNECT_TIMEOUT_MS
            conn.readTimeout = AVATAR_READ_TIMEOUT_MS
            conn.instanceFollowRedirects = true
            if (conn.responseCode !in 200..299) {
                null
            } else {
                conn.inputStream.use { stream ->
                    val bytes = stream.readBytes()
                    bytes.takeIf { it.isNotEmpty() && it.size <= AVATAR_MAX_BYTES }
                }
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: IOException) {
            Log.d("AccountAvatar", "avatar fetch failed: ${error.javaClass.simpleName}")
            null
        } finally {
            conn.disconnect()
        }
    }
}

@Composable
fun AccountAvatar(
    name: String?,
    imageUrl: String?,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val context = LocalContext.current
    val pixels = with(LocalDensity.current) { size.toPx().roundToInt().coerceAtLeast(32) }
    val sizedKey = remember(imageUrl, pixels) { imageUrl?.let { AvatarImageCache.sizedUrl(it, pixels) } }
    var bitmap by remember(sizedKey) { mutableStateOf(sizedKey?.let(AvatarImageCache::peek)) }

    LaunchedEffect(imageUrl, pixels) {
        if (imageUrl.isNullOrBlank()) {
            bitmap = null
            return@LaunchedEffect
        }
        val loaded = AvatarImageCache.load(context, imageUrl, pixels)
        if (loaded != null) bitmap = loaded
    }

    val initials = remember(name) { avatarInitials(name) }
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(size)
                .clip(CircleShape)
                .background(palette.raised)
                .border(1.dp, palette.border, CircleShape),
    ) {
        if (initials != null) {
            Text(
                text = initials,
                style = typography.ui((size.value * 0.4f).roundToInt().toFloat(), FontWeight.SemiBold),
                color = palette.secondary,
            )
        } else {
            BrandMark(vector = PhoneIcons.User, size = size * 0.54f, tint = palette.secondary)
        }
        val photo = bitmap
        if (photo != null) {
            Image(
                bitmap = photo,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
}

private fun avatarInitials(name: String?): String? {
    val words = name?.trim()?.split(Regex("\\s+"))?.filter { it.isNotEmpty() }.orEmpty()
    if (words.isEmpty()) return null
    val first = words.first().firstOrNull { it.isLetterOrDigit() }
    val last = if (words.size > 1) words.last().firstOrNull { it.isLetterOrDigit() } else null
    return listOfNotNull(first, last).joinToString("").uppercase().ifEmpty { null }
}
