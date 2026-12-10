package com.nodelike.sikemux.core

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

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
