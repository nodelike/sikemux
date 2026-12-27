package com.nodelike.sikemux.design

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.dp

private val EDGE_FADE = 20.dp

/** Fades a list out where it runs on past its top or bottom edge, and leaves an end it has reached crisp. */
fun Modifier.fadeEdges(list: LazyListState): Modifier =
    graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
        .drawWithCache {
            val reach = EDGE_FADE.toPx()
            val strip = Size(size.width, reach)
            val under = Brush.verticalGradient(listOf(Color.Transparent, Color.Black), startY = 0f, endY = reach)
            val over = Brush.verticalGradient(listOf(Color.Black, Color.Transparent), startY = 0f, endY = reach)
            onDrawWithContent {
                drawContent()
                translate(top = list.hiddenAbove(reach) - reach) {
                    drawRect(under, size = strip, blendMode = BlendMode.DstIn)
                }
                translate(top = size.height - list.hiddenBelow(reach)) {
                    drawRect(over, size = strip, blendMode = BlendMode.DstIn)
                }
            }
        }

private fun LazyListState.hiddenAbove(limit: Float): Float =
    if (firstVisibleItemIndex > 0) limit else firstVisibleItemScrollOffset.toFloat().coerceAtMost(limit)

private fun LazyListState.hiddenBelow(limit: Float): Float {
    val layout = layoutInfo
    val last = layout.visibleItemsInfo.lastOrNull() ?: return 0f
    if (last.index < layout.totalItemsCount - 1) return limit
    val end = last.offset + last.size + layout.afterContentPadding
    return (end - layout.viewportEndOffset).toFloat().coerceIn(0f, limit)
}
