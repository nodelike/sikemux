package com.nodelike.sikemux.design

import androidx.compose.foundation.ScrollState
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
import androidx.compose.ui.unit.Dp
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

/** Fades a scrolled column out where it runs on past its top or bottom edge. */
fun Modifier.fadeScrollEdges(
    scroll: ScrollState,
    top: Dp = EDGE_FADE,
    bottom: Dp = EDGE_FADE,
): Modifier =
    graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
        .drawWithCache {
            val head = top.toPx()
            val foot = bottom.toPx()
            val under = Brush.verticalGradient(listOf(Color.Transparent, Color.Black), startY = 0f, endY = head)
            val over = Brush.verticalGradient(listOf(Color.Black, Color.Transparent), startY = 0f, endY = foot)
            onDrawWithContent {
                drawContent()
                translate(top = scroll.hiddenBefore(head) - head) {
                    drawRect(under, size = Size(size.width, head), blendMode = BlendMode.DstIn)
                }
                translate(top = size.height - scroll.hiddenAfter(foot)) {
                    drawRect(over, size = Size(size.width, foot), blendMode = BlendMode.DstIn)
                }
            }
        }

/** Fades a line scrolled sideways out where it runs on past its start or end. */
fun Modifier.fadeScrollSides(
    scroll: ScrollState,
    start: Dp,
    end: Dp,
): Modifier =
    graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
        .drawWithCache {
            val head = start.toPx()
            val foot = end.toPx()
            val under = Brush.horizontalGradient(listOf(Color.Transparent, Color.Black), startX = 0f, endX = head)
            val over = Brush.horizontalGradient(listOf(Color.Black, Color.Transparent), startX = 0f, endX = foot)
            onDrawWithContent {
                drawContent()
                translate(left = scroll.hiddenBefore(head) - head) {
                    drawRect(under, size = Size(head, size.height), blendMode = BlendMode.DstIn)
                }
                translate(left = size.width - scroll.hiddenAfter(foot)) {
                    drawRect(over, size = Size(foot, size.height), blendMode = BlendMode.DstIn)
                }
            }
        }

private fun ScrollState.hiddenBefore(limit: Float): Float = value.toFloat().coerceIn(0f, limit)

// `maxValue` is Int.MAX_VALUE until the first measure.
private fun ScrollState.hiddenAfter(limit: Float): Float =
    if (maxValue == Int.MAX_VALUE) 0f else (maxValue - value).toFloat().coerceIn(0f, limit)
