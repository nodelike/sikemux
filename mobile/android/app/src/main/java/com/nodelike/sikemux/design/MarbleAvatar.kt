package com.nodelike.sikemux.design

import android.graphics.Bitmap
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import android.util.LruCache
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import kotlin.math.abs

private const val VIEWBOX_SIZE = 80f
private const val VIEWBOX_CENTER = 40f
private const val BLUR_STD_DEV = 7f
private const val BLUR_RADIUS_SLOPE = 0.57735f
private const val BLUR_RADIUS_OFFSET = 0.5f
private const val MARBLE_CACHE_ENTRIES = 64

private val MARBLE_PALETTES: Array<IntArray> =
    arrayOf(
        intArrayOf(0xFF00686C.toInt(), 0xFF32C2B9.toInt(), 0xFFEDECB3.toInt(), 0xFFFAD928.toInt(), 0xFFFF9915.toInt()),
        intArrayOf(0xFF002C2B.toInt(), 0xFFFF3D00.toInt(), 0xFFFFBC11.toInt(), 0xFF0A837F.toInt(), 0xFF076461.toInt()),
        intArrayOf(0xFF244242.toInt(), 0xFF51BD9C.toInt(), 0xFFA3E3B1.toInt(), 0xFFFFE8B3.toInt(), 0xFFFF2121.toInt()),
        intArrayOf(0xFFA8AB9B.toInt(), 0xFF172A38.toInt(), 0xFFEC4B5D.toInt(), 0xFFF48773.toInt(), 0xFFE0C590.toInt()),
    )

@Immutable
private data class MarbleCacheKey(
    val seed: String,
    val paletteIndex: Int,
    val sizePx: Int,
)

private data class MarbleElement(
    val color: Int,
    val x: Float,
    val y: Float,
    val scale: Float,
    val rotate: Float,
)

private val marbleCache = LruCache<MarbleCacheKey, ImageBitmap>(MARBLE_CACHE_ENTRIES)

@Composable
fun MarbleAvatar(
    seed: String,
    place: Int,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val sizePx = with(LocalDensity.current) { size.roundToPx().coerceAtLeast(1) }
    val paletteIndex = Math.floorMod(place, MARBLE_PALETTES.size)
    val bitmap =
        remember(seed, paletteIndex, sizePx) {
            val key = MarbleCacheKey(seed, paletteIndex, sizePx)
            synchronized(marbleCache) {
                marbleCache.get(key) ?: bakeMarble(seed, paletteIndex, sizePx).also { marbleCache.put(key, it) }
            }
        }
    Image(
        bitmap = bitmap,
        contentDescription = null,
        contentScale = ContentScale.Crop,
        modifier = modifier.size(size).clip(CircleShape),
    )
}

private fun bakeMarble(
    seed: String,
    paletteIndex: Int,
    sizePx: Int,
): ImageBitmap {
    val palette = MARBLE_PALETTES[paletteIndex]
    val number = marbleHash(seed)
    val elements =
        Array(3) { at ->
            val partSeed = number * (at + 1L)
            MarbleElement(
                color = palette[((number + at) % palette.size.toLong()).toInt()],
                x = marbleUnit(partSeed, 8L, 1).toFloat(),
                y = marbleUnit(partSeed, 8L, 2).toFloat(),
                scale = (1.2 + marbleUnit(partSeed, 4L, 0).toDouble() / 10.0).toFloat(),
                rotate = marbleUnit(partSeed, 360L, 1).toFloat(),
            )
        }
    val first = elements[0]
    val second = elements[1]
    val third = elements[2]

    val bitmap = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap)
    canvas.drawColor(first.color)

    val viewScale = sizePx.toFloat() / VIEWBOX_SIZE
    val blurSigma = BLUR_STD_DEV * third.scale * viewScale
    val blurRadius = ((blurSigma - BLUR_RADIUS_OFFSET) / BLUR_RADIUS_SLOPE).coerceAtLeast(1f)
    val blurFilter = BlurMaskFilter(blurRadius, BlurMaskFilter.Blur.NORMAL)

    val secondPath = buildFirstShape().apply { transform(elementMatrix(second, third.scale, viewScale)) }
    val secondPaint =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = second.color
            style = Paint.Style.FILL
            maskFilter = blurFilter
        }
    canvas.drawPath(secondPath, secondPaint)

    val thirdPath = buildSecondShape().apply { transform(elementMatrix(third, third.scale, viewScale)) }
    val thirdPaint =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = third.color
            style = Paint.Style.FILL
            maskFilter = blurFilter
            xfermode = PorterDuffXfermode(PorterDuff.Mode.OVERLAY)
        }
    canvas.drawPath(thirdPath, thirdPaint)

    return bitmap.asImageBitmap()
}

private fun elementMatrix(
    part: MarbleElement,
    scale: Float,
    viewScale: Float,
): Matrix =
    Matrix().apply {
        postScale(scale, scale)
        postRotate(part.rotate, VIEWBOX_CENTER, VIEWBOX_CENTER)
        postTranslate(part.x, part.y)
        postScale(viewScale, viewScale)
    }

private fun buildFirstShape(): Path =
    Path().apply {
        moveTo(32.414f, 59.35f)
        lineTo(50.376f, 70.5f)
        lineTo(72.5f, 70.5f)
        lineTo(72.5f, -0.5f)
        lineTo(33.728f, -0.5f)
        lineTo(26.5f, 13.381f)
        lineTo(45.557f, 40.461f)
        close()
    }

private fun buildSecondShape(): Path =
    Path().apply {
        moveTo(22.216f, 24f)
        lineTo(0f, 46.75f)
        lineTo(14.108f, 84.879f)
        lineTo(78f, 86f)
        lineTo(74.919f, 26.724f)
        lineTo(52.541f, 30.729f)
        lineTo(65.513f, 50.915f)
        lineTo(42.163f, 78.310f)
        lineTo(22.215f, 24f)
        close()
    }

private fun marbleHash(seed: String): Long {
    var sum = 0
    for (ch in seed) {
        sum = ((sum shl 5) - sum) + ch.code
    }
    return abs(sum.toLong())
}

private fun marbleUnit(
    number: Long,
    range: Long,
    place: Int,
): Long {
    val value = number % range
    val divisor =
        when (place) {
            1 -> 10L
            2 -> 100L
            else -> 1L
        }
    return if (place != 0 && ((number / divisor) % 10L) % 2L == 0L) -value else value
}
