package com.nodelike.sikemux.chat.transcript

import android.content.Context
import android.graphics.ImageDecoder
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.drawable.Drawable
import android.util.Log
import android.widget.ImageView
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.nodelike.sikemux.core.GifRef
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import kotlin.math.max
import kotlin.math.roundToInt

/** The longest side a GIF is drawn at, as the Mac draws it. */
private const val GIF_SIDE_DP = 300f
private const val GIF_MAX_BYTES = 8 * 1024 * 1024
private const val GIF_TIMEOUT_MS = 10_000

private sealed interface GifLoad {
    data object Loading : GifLoad

    data object Failed : GifLoad

    data class Shown(
        val drawable: Drawable,
    ) : GifLoad
}

/** A GIF the agent sent, where it sent it, centred across the reply and credited as KLIPY asks. */
@Composable
fun GifPartView(gif: GifRef) {
    val palette = SikemuxTheme.palette
    val context = LocalContext.current
    val density = LocalDensity.current
    val width = max(gif.width, 1L).toFloat()
    val height = max(gif.height, 1L).toFloat()
    val scale = minOf(GIF_SIDE_DP / max(width, height), 1f)
    val boxWidth = (width * scale).dp
    val boxHeight = (height * scale).dp
    val targetWidth = with(density) { boxWidth.toPx() }.roundToInt().coerceAtLeast(1)
    val targetHeight = with(density) { boxHeight.toPx() }.roundToInt().coerceAtLeast(1)
    var load by remember(gif.url) { mutableStateOf<GifLoad>(GifLoad.Loading) }

    LaunchedEffect(gif.url, targetWidth, targetHeight) {
        load = GifFiles.decode(context, gif.url, targetWidth, targetHeight)?.let(GifLoad::Shown) ?: GifLoad.Failed
    }

    val shape = RoundedCornerShape(SikemuxRadius.row)
    Column(
        modifier = Modifier.fillMaxWidth().padding(vertical = 6.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier.size(boxWidth, boxHeight).clip(shape).background(palette.raised),
        ) {
            when (val shown = load) {
                is GifLoad.Shown -> AnimatedGif(shown.drawable)
                GifLoad.Failed ->
                    Text(
                        text = gif.title,
                        style = SikemuxTheme.typography.ui(11f),
                        color = palette.tertiary,
                        maxLines = 2,
                        modifier = Modifier.padding(12.dp),
                    )
                GifLoad.Loading -> Unit
            }
        }
        Text(text = "Powered by KLIPY", style = SikemuxTheme.typography.ui(10f), color = palette.tertiary)
    }
}

@Composable
private fun AnimatedGif(drawable: Drawable) {
    DisposableEffect(drawable) {
        (drawable as? AnimatedImageDrawable)?.start()
        onDispose { (drawable as? AnimatedImageDrawable)?.stop() }
    }
    AndroidView(
        factory = { ImageView(it).apply { scaleType = ImageView.ScaleType.CENTER_CROP } },
        update = { it.setImageDrawable(drawable) },
        onRelease = { it.setImageDrawable(null) },
        modifier = Modifier.fillMaxSize(),
    )
}

/** GIFs kept on disk by URL, so scrolling back to one or reopening a chat does not fetch it again. */
private object GifFiles {
    suspend fun decode(
        context: Context,
        url: String,
        width: Int,
        height: Int,
    ): Drawable? =
        withContext(Dispatchers.IO) {
            val file = fileFor(context, url)
            if (!file.isFile && !fetch(url, file)) return@withContext null
            try {
                ImageDecoder.decodeDrawable(ImageDecoder.createSource(file)) { decoder, info, _ ->
                    if (info.size.width > width || info.size.height > height) decoder.setTargetSize(width, height)
                }
            } catch (error: IOException) {
                Log.d("GifPart", "GIF decode failed: ${error.javaClass.simpleName}")
                file.delete()
                null
            }
        }

    private fun fileFor(
        context: Context,
        url: String,
    ): File {
        val hash =
            MessageDigest
                .getInstance("SHA-256")
                .digest(url.toByteArray())
                .joinToString("") { "%02x".format(it) }
                .take(32)
        return File(File(context.cacheDir, "gifs"), "$hash.gif")
    }

    private fun fetch(
        url: String,
        file: File,
    ): Boolean {
        if (!url.startsWith("https://")) return false
        val conn = runCatching { URL(url).openConnection() as? HttpURLConnection }.getOrNull() ?: return false
        return try {
            conn.connectTimeout = GIF_TIMEOUT_MS
            conn.readTimeout = GIF_TIMEOUT_MS
            if (conn.responseCode !in 200..299) return false
            val bytes = conn.inputStream.use { it.readCapped(GIF_MAX_BYTES) } ?: return false
            file.parentFile?.mkdirs()
            val partial = File(file.parentFile, "${file.name}.part")
            partial.writeBytes(bytes)
            partial.renameTo(file)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: IOException) {
            Log.d("GifPart", "GIF fetch failed: ${error.javaClass.simpleName}")
            false
        } finally {
            conn.disconnect()
        }
    }

    /** The stream's bytes, or null when it is empty or longer than `limit`. */
    private fun InputStream.readCapped(limit: Int): ByteArray? {
        val out = ByteArrayOutputStream()
        val buffer = ByteArray(16 * 1024)
        while (out.size() <= limit) {
            val read = read(buffer)
            if (read < 0) break
            out.write(buffer, 0, read)
        }
        return out.toByteArray().takeIf { it.isNotEmpty() && it.size <= limit }
    }
}
