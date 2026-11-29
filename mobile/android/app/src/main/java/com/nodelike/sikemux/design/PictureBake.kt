package com.nodelike.sikemux.design

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import androidx.compose.runtime.Immutable
import java.io.File
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sqrt

@Immutable
internal data class BakedPicture(
    val path: String,
    val glowSize: Float,
    val atlas: Bitmap,
    val aspect: Float,
)

internal object PictureBake {
    private const val WIDEST_PX = 1600
    private const val GLOW_LONGEST = 320.0
    private const val GLOW_THRESHOLD = 0.45

    fun atlas(
        file: File,
        glowSize: Float,
    ): BakedPicture? {
        if (!file.exists()) return null
        val source = decodeBounded(file) ?: return null
        val width = source.width
        val height = source.height
        val glowBitmap = buildGlow(source, glowSize.toDouble())
        val atlas = Bitmap.createBitmap(width, height * 2, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(atlas)
        canvas.drawColor(0xFF000000.toInt())
        val paint = Paint(Paint.FILTER_BITMAP_FLAG)
        canvas.drawBitmap(source, 0f, 0f, paint)
        canvas.drawBitmap(glowBitmap, null, Rect(0, height, width, height * 2), paint)
        source.recycle()
        glowBitmap.recycle()
        return BakedPicture(
            path = file.absolutePath,
            glowSize = glowSize,
            atlas = atlas,
            aspect = width.toFloat() / max(height, 1).toFloat(),
        )
    }

    private fun decodeBounded(file: File): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.absolutePath, bounds)
        val longest = max(bounds.outWidth, bounds.outHeight)
        if (longest <= 0) return null
        var sample = 1
        while (longest / (sample * 2) >= WIDEST_PX) {
            sample *= 2
        }
        val opts = BitmapFactory.Options().apply { inSampleSize = sample }
        val decoded = BitmapFactory.decodeFile(file.absolutePath, opts) ?: return null
        val decodedLongest = max(decoded.width, decoded.height)
        if (decodedLongest <= WIDEST_PX) return decoded
        val scale = WIDEST_PX.toFloat() / decodedLongest.toFloat()
        val scaled =
            Bitmap.createScaledBitmap(
                decoded,
                max((decoded.width * scale).roundToInt(), 1),
                max((decoded.height * scale).roundToInt(), 1),
                true,
            )
        if (scaled !== decoded) decoded.recycle()
        return scaled
    }

    private fun buildGlow(
        picture: Bitmap,
        glowSize: Double,
    ): Bitmap {
        val shrink = GLOW_LONGEST / max(picture.width, picture.height).toDouble()
        val w = max((picture.width * shrink).roundToInt(), 1)
        val h = max((picture.height * shrink).roundToInt(), 1)
        val small = Bitmap.createScaledBitmap(picture, w, h, true)
        val argb = IntArray(w * h)
        small.getPixels(argb, 0, w, 0, 0, w, h)
        if (small !== picture) small.recycle()

        val bright =
            IntArray(w * h) { idx ->
                val px = argb[idx]
                val r = (px ushr 16) and 0xFF
                val g = (px ushr 8) and 0xFF
                val b = px and 0xFF
                val lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
                (max((lum - GLOW_THRESHOLD) / (1.0 - GLOW_THRESHOLD), 0.0) * 255.0).toInt()
            }

        val spread = 1.0 + glowSize * 10.0
        val near = blurred(bright, w, h, spread)
        val far = blurred(bright, w, h, spread * 3.0)
        val outPixels =
            IntArray(w * h) { idx ->
                val v = min((near[idx] * 1.2 + far[idx] * 0.8).toInt(), 255)
                (0xFF shl 24) or (v shl 16) or (v shl 8) or v
            }
        return Bitmap.createBitmap(outPixels, w, h, Bitmap.Config.ARGB_8888)
    }

    private fun blurred(
        pixels: IntArray,
        width: Int,
        height: Int,
        sigma: Double,
    ): IntArray {
        val passes = 3.0
        var lower = floor(sqrt(12.0 * sigma * sigma / passes + 1.0))
        if (lower % 2.0 == 0.0) lower -= 1.0
        val upper = lower + 2.0
        val split = max((0.25 * passes * (lower + 3.0) - 3.0 * sigma * sigma / (lower + 1.0)).roundToInt(), 0)
        val radii =
            IntArray(3) { pass ->
                val half = max((if (pass < split) lower else upper).toInt() - 1, 0) / 2
                if (half % 2 == 0) half + 1 else half
            }
        val out = pixels.copyOf()
        val across = IntArray(pixels.size)
        for (radius in radii) {
            boxBlur(out, across, count = height, length = width, step = 1, stride = width, radius = radius)
            boxBlur(across, out, count = width, length = height, step = width, stride = 1, radius = radius)
        }
        return out
    }

    private fun boxBlur(
        source: IntArray,
        target: IntArray,
        count: Int,
        length: Int,
        step: Int,
        stride: Int,
        radius: Int,
    ) {
        val span = (2 * radius + 1).toDouble()
        for (run in 0 until count) {
            val first = run * stride

            fun sample(index: Int): Int = source[first + index.coerceIn(0, length - 1) * step]
            var sum = 0
            for (offset in -radius..radius) {
                sum += sample(offset)
            }
            for (index in 0 until length) {
                target[first + index * step] = (sum / span).roundToInt()
                sum += sample(index + radius + 1) - sample(index - radius)
            }
        }
    }
}
