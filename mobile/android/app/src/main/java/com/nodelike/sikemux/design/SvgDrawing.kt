package com.nodelike.sikemux.design

import androidx.compose.runtime.Immutable
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.withTransform
import kotlin.math.max
import kotlin.math.min

internal sealed interface SvgPaint {
    data class Solid(
        val color: Color,
    ) : SvgPaint

    data class Linear(
        val stops: List<Pair<Float, Color>>,
        val x1: Float,
        val y1: Float,
        val x2: Float,
        val y2: Float,
    ) : SvgPaint

    data class Radial(
        val stops: List<Pair<Float, Color>>,
        val cx: Float,
        val cy: Float,
        val r: Float,
    ) : SvgPaint
}

internal data class SvgStroke(
    val width: Float,
    val cap: StrokeCap,
    val join: StrokeJoin,
    val dash: FloatArray?,
)

internal class SvgItem(
    val path: Path,
    val bounds: Rect,
    val fill: SvgPaint?,
    val stroke: SvgPaint?,
    val strokeStyle: SvgStroke,
    val opacity: Float,
    val fillOpacity: Float,
    val clip: Path?,
)

@Immutable
internal class SvgDrawing(
    val viewBoxX: Float,
    val viewBoxY: Float,
    val viewBoxW: Float,
    val viewBoxH: Float,
    val items: List<SvgItem>,
) {
    fun draw(scope: DrawScope) {
        val w = scope.size.width
        val h = scope.size.height
        if (w <= 0f || h <= 0f) return
        if (viewBoxW <= 0f || viewBoxH <= 0f) return
        val scale = min(w / viewBoxW, h / viewBoxH)
        val dx = (w - viewBoxW * scale) * 0.5f - viewBoxX * scale
        val dy = (h - viewBoxH * scale) * 0.5f - viewBoxY * scale
        scope.withTransform({
            translate(left = dx, top = dy)
            scale(scaleX = scale, scaleY = scale, pivot = Offset.Zero)
        }) {
            for (item in items) {
                if (item.clip != null) {
                    clipPath(item.clip) { drawItem(item) }
                } else {
                    drawItem(item)
                }
            }
        }
    }

    private fun DrawScope.drawItem(item: SvgItem) {
        item.fill?.let { paint ->
            val alpha = (item.opacity * item.fillOpacity).coerceIn(0f, 1f)
            if (alpha > 0f) {
                when (paint) {
                    is SvgPaint.Solid -> drawPath(item.path, color = paint.color, alpha = alpha, style = Fill)
                    else -> drawPath(item.path, brush = toBrush(paint, item.bounds), alpha = alpha, style = Fill)
                }
            }
        }
        item.stroke?.let { paint ->
            val alpha = item.opacity.coerceIn(0f, 1f)
            if (alpha > 0f) {
                val style =
                    Stroke(
                        width = item.strokeStyle.width,
                        cap = item.strokeStyle.cap,
                        join = item.strokeStyle.join,
                        pathEffect = item.strokeStyle.dash?.let { PathEffect.dashPathEffect(it, 0f) },
                    )
                when (paint) {
                    is SvgPaint.Solid -> drawPath(item.path, color = paint.color, alpha = alpha, style = style)
                    else -> drawPath(item.path, brush = toBrush(paint, item.bounds), alpha = alpha, style = style)
                }
            }
        }
    }

    private fun toBrush(
        paint: SvgPaint,
        bounds: Rect,
    ): Brush =
        when (paint) {
            is SvgPaint.Solid -> Brush.linearGradient(listOf(paint.color, paint.color))
            is SvgPaint.Linear ->
                Brush.linearGradient(
                    colorStops =
                        if (paint.stops.size == 1) {
                            arrayOf(paint.stops[0], paint.stops[0])
                        } else {
                            paint.stops.toTypedArray()
                        },
                    start = Offset(bounds.left + paint.x1 * bounds.width, bounds.top + paint.y1 * bounds.height),
                    end = Offset(bounds.left + paint.x2 * bounds.width, bounds.top + paint.y2 * bounds.height),
                )
            is SvgPaint.Radial ->
                Brush.radialGradient(
                    colorStops =
                        if (paint.stops.size == 1) {
                            arrayOf(paint.stops[0], paint.stops[0])
                        } else {
                            paint.stops.toTypedArray()
                        },
                    center = Offset(bounds.left + paint.cx * bounds.width, bounds.top + paint.cy * bounds.height),
                    radius = max(paint.r * max(bounds.width, bounds.height), 0.001f),
                )
        }

    companion object {
        fun parse(svg: String): SvgDrawing? = runCatching { SvgParser().read(svg) }.getOrNull()
    }
}
