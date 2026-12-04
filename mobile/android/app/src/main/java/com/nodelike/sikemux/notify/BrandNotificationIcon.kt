package com.nodelike.sikemux.notify

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.drawable.Icon
import androidx.core.content.ContextCompat
import com.nodelike.sikemux.R

internal object BrandNotificationIcon {
    private const val SIZE_PX = 168
    private const val MARK_INSET_PX = 30
    private const val FALLBACK_GROUND = 0xFF0C0B14.toInt()

    @Volatile
    private var cachedBitmap: Bitmap? = null

    fun bitmap(context: Context): Bitmap {
        cachedBitmap?.let { return it }
        return synchronized(this) {
            cachedBitmap ?: render(context.applicationContext).also { cachedBitmap = it }
        }
    }

    fun icon(context: Context): Icon = Icon.createWithBitmap(bitmap(context))

    private fun render(context: Context): Bitmap {
        val bitmap = Bitmap.createBitmap(SIZE_PX, SIZE_PX, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        val background = ContextCompat.getDrawable(context, R.drawable.ic_launcher_background)
        if (background != null) {
            background.setBounds(0, 0, SIZE_PX, SIZE_PX)
            background.draw(canvas)
        } else {
            canvas.drawColor(FALLBACK_GROUND)
        }
        ContextCompat.getDrawable(context, R.drawable.ic_stat_sikemux)?.let { mark ->
            mark.setBounds(MARK_INSET_PX, MARK_INSET_PX, SIZE_PX - MARK_INSET_PX, SIZE_PX - MARK_INSET_PX)
            mark.draw(canvas)
        }
        return bitmap
    }
}
