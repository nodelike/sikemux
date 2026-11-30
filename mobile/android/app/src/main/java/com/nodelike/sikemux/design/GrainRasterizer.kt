package com.nodelike.sikemux.design

import android.graphics.Bitmap
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min

internal class GrainRasterizer {
    private var width = 0
    private var height = 0
    private var pixels = IntArray(0)
    private var front: Bitmap? = null
    private var back: Bitmap? = null
    private var useFront = true

    fun render(
        widthDp: Float,
        heightDp: Float,
        time: Float,
        ink: Color,
    ): Bitmap? {
        val w = max((widthDp / CELL_DP).toInt(), 1).coerceAtMost(MAX_CELLS)
        val h = max((heightDp / CELL_DP).toInt(), 1).coerceAtMost(MAX_CELLS)
        val sizeChanged = w != width || h != height
        if (sizeChanged || front == null) {
            width = w
            height = h
            pixels = IntArray(w * h)
            front = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
            back = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        }
        val target = (if (useFront) front else back) ?: return null
        useFront = !useFront

        val litColor = ink.toArgb()
        val halfW = widthDp * 0.5f
        val halfH = heightDp * 0.5f
        val t = 0.5f * time
        val shift1 = 0.3f * t
        val shift2 = 0.32f * t
        val buf = pixels

        var idx = 0
        for (row in 0 until h) {
            val dpY = (row + 0.5f) * CELL_DP
            val pointY = (heightDp - dpY) - halfH
            val cellY = floor(pointY / CELL_DP)
            val pixY = (cellY + 0.5f) * CELL_DP
            val uvY = ((pixY / 2.4f) + 0.5f) * 0.001f
            val cy = cellY.toInt()
            for (col in 0 until w) {
                val dpX = (col + 0.5f) * CELL_DP
                val pointX = dpX - halfW
                val cellX = floor(pointX / CELL_DP)
                val pixX = (cellX + 0.5f) * CELL_DP
                val uvX = ((pixX / 2.4f) + 0.5f) * 0.001f
                val n = 0.5f * snoise(uvX, uvY - shift1) + 0.5f * snoise(2.0f * uvX, 2.0f * uvY + shift2)
                val shape = smoothstep(0.3f, 0.9f, 0.5f + 0.5f * n)
                val bayer = bayer8(cellX.toInt(), cy)
                buf[idx++] = if (shape + bayer >= 1.0f) litColor else 0
            }
        }
        target.setPixels(buf, 0, w, 0, 0, w, h)
        return target
    }

    companion object {
        private const val CELL_DP = 3.0f
        private const val MAX_CELLS = 240
        private const val C_X = 0.21132487f
        private const val C_Y = 0.36602542f
        private const val C_Z = -0.57735026f
        private const val C_W = 0.024390243f

        private val BAYER8 =
            FloatArray(64) { i ->
                val x = i and 7
                val y = i ushr 3
                bayer2(x, y) + bayer2(x shr 1, y shr 1) * 0.25f + bayer2(x shr 2, y shr 2) * 0.0625f
            }

        private fun bayer2(
            x: Int,
            y: Int,
        ): Float {
            val px = x and 1
            val py = y and 1
            val diff = if (px == py) 0 else 1
            return (diff * 2 + py) * 0.25f
        }

        private fun bayer8(
            cx: Int,
            cy: Int,
        ): Float = BAYER8[((cy and 7) shl 3) or (cx and 7)]

        private fun smoothstep(
            edge0: Float,
            edge1: Float,
            x: Float,
        ): Float {
            val v = min(max((x - edge0) / (edge1 - edge0), 0f), 1f)
            return v * v * (3f - 2f * v)
        }

        private fun mod289(v: Float): Float = v - 289.0f * floor(v / 289.0f)

        private fun permute(v: Float): Float = mod289((v * 34.0f + 1.0f) * v)

        private fun snoise(
            vx: Float,
            vy: Float,
        ): Float {
            val s = (vx + vy) * C_Y
            val ix = floor(vx + s)
            val iy = floor(vy + s)
            val t = (ix + iy) * C_X
            val x0x = vx - ix + t
            val x0y = vy - iy + t
            val i1x = if (x0x > x0y) 1.0f else 0.0f
            val i1y = if (x0x > x0y) 0.0f else 1.0f
            val x1x = x0x + C_X - i1x
            val x1y = x0y + C_X - i1y
            val x2x = x0x + C_Z
            val x2y = x0y + C_Z
            val mix = mod289(ix)
            val miy = mod289(iy)
            val p0 = permute(permute(miy) + mix)
            val p1 = permute(permute(miy + i1y) + mix + i1x)
            val p2 = permute(permute(miy + 1.0f) + mix + 1.0f)

            var m0 = max(0.5f - (x0x * x0x + x0y * x0y), 0.0f)
            var m1 = max(0.5f - (x1x * x1x + x1y * x1y), 0.0f)
            var m2 = max(0.5f - (x2x * x2x + x2y * x2y), 0.0f)
            m0 *= m0
            m0 *= m0
            m1 *= m1
            m1 *= m1
            m2 *= m2
            m2 *= m2

            val gx0 = gradDot(p0, x0x, x0y, m0)
            val gx1 = gradDot(p1, x1x, x1y, m1)
            val gx2 = gradDot(p2, x2x, x2y, m2)
            return 130.0f * (gx0 + gx1 + gx2)
        }

        private fun gradDot(
            p: Float,
            dx: Float,
            dy: Float,
            m: Float,
        ): Float {
            if (m <= 0f) return 0f
            val f = p * C_W
            val x = 2.0f * (f - floor(f)) - 1.0f
            val h = if (x >= 0f) x - 0.5f else -x - 0.5f
            val a0 = x - floor(x + 0.5f)
            val norm = m * (1.7928429f - 0.85373473f * (a0 * a0 + h * h))
            return norm * (a0 * dx + h * dy)
        }
    }
}
